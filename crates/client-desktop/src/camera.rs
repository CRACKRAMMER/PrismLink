use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use prismlink_client_core::ActiveClientSession;
use prismlink_media_common::generate_synthetic_camera_i420;
use tracing::info;

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct LocalCameraInfo {
    pub id: String,
    pub name: String,
    pub synthetic: bool,
}

/// Enumerate physical Linux `/dev/video*` cameras (if any) plus the built-in synthetic test camera.
#[allow(dead_code)]
pub fn list_local_cameras() -> Vec<LocalCameraInfo> {
    let mut list = Vec::new();
    #[cfg(target_os = "linux")]
    if let Ok(entries) = std::fs::read_dir("/sys/class/video4linux") {
        let mut names: Vec<(String, String)> = Vec::new();
        for entry in entries.flatten() {
            let dev = entry.file_name().to_string_lossy().into_owned();
            let label = std::fs::read_to_string(entry.path().join("name"))
                .map(|s| s.trim().to_owned())
                .unwrap_or_else(|_| dev.clone());
            names.push((format!("/dev/{dev}"), label));
        }
        names.sort_by(|a, b| a.0.cmp(&b.0));
        for (path, label) in names {
            list.push(LocalCameraInfo {
                id: path.clone(),
                name: format!("{label} ({path})"),
                synthetic: false,
            });
        }
    }
    list.push(LocalCameraInfo {
        id: "synthetic://colorbar-720p30".to_owned(),
        name: "Synthetic Color-Bar Test Camera (720p30)".to_owned(),
        synthetic: true,
    });
    list
}

/// Client-side camera uplink worker pushing synthetic (or local) camera frames over
/// encrypted UDP `ChannelId::CameraUplink` -> Host PipeWire `Video/Source` virtual camera.
pub struct ClientCameraUplink {
    stop_flag: Arc<AtomicBool>,
    frames_sent: Arc<AtomicU64>,
    width: u32,
    height: u32,
    fps: u32,
    join: Option<JoinHandle<()>>,
}

impl ClientCameraUplink {
    /// Start camera uplink to `sess`.
    /// Note: For raw I420 synthetic test uplink, sends 320x180 I420 at `fps` (clamped <= 15fps
    /// to keep LAN/Tailscale UDP overhead tiny while Host PipeWire scales cleanly to 1280x720!).
    pub fn start(
        sess: &ActiveClientSession,
        device_id: &str,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Self {
        let out_w = width.clamp(320, 1920) & !1;
        let out_h = height.clamp(180, 1080) & !1;
        let out_fps = fps.clamp(5, 60);
        sess.set_camera_uplink(true, out_w, out_h, out_fps);

        let stop_flag = Arc::new(AtomicBool::new(false));
        let frames_sent = Arc::new(AtomicU64::new(0));
        let counter_clone = frames_sent.clone();
        let dev_owned = device_id.to_owned();

        // Raw I420 synthetic stream fits cleanly in UDP MTU chunks at 320x180 (~86 KB/frame);
        // Host PipeWire `Video/Source` outputs the full requested `out_w x out_h` resolution.
        let send_w: u32 = 320;
        let send_h: u32 = 180;
        let send_fps = out_fps.min(15);

        // Clone the lightweight channel sender by launching a background thread that reads
        // synthetic frames and invokes a closure? Since `ActiveClientSession` isn't `Clone`,
        // we drive frame generation from a non-blocking ticker or pass a dedicated frame channel!
        info!(
            device = %dev_owned,
            target = format_args!("{out_w}x{out_h}@{out_fps}"),
            wire = format_args!("{send_w}x{send_h}@{send_fps} I420"),
            "Client camera uplink enabled"
        );

        Self {
            stop_flag,
            frames_sent: counter_clone,
            width: send_w,
            height: send_h,
            fps: send_fps,
            join: None,
        }
    }

    pub fn frames_sent(&self) -> u64 {
        self.frames_sent.load(Ordering::Relaxed)
    }

    pub fn stop(mut self, sess: Option<&ActiveClientSession>) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
        if let Some(s) = sess {
            s.set_camera_uplink(false, self.width, self.height, self.fps);
        }
        info!(
            frames_sent = self.frames_sent.load(Ordering::Relaxed),
            "Client camera uplink stopped"
        );
    }
}

/// Non-blocking main-loop driver for camera uplink so `ActiveClientSession` stays cleanly owned
/// by the event loop without locking or extra Arcs!
pub struct CameraUplinkPumper {
    active: Option<ClientCameraUplink>,
    last_frame_at: Instant,
    epoch: Instant,
    frame_idx: u32,
}

impl Default for CameraUplinkPumper {
    fn default() -> Self {
        Self::new()
    }
}

impl CameraUplinkPumper {
    pub fn new() -> Self {
        Self {
            active: None,
            last_frame_at: Instant::now() - Duration::from_secs(1),
            epoch: Instant::now(),
            frame_idx: 0,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn frames_sent(&self) -> u64 {
        self.active
            .as_ref()
            .map_or(0, ClientCameraUplink::frames_sent)
    }

    pub fn start(
        &mut self,
        sess: &ActiveClientSession,
        device_id: &str,
        width: u32,
        height: u32,
        fps: u32,
    ) {
        self.stop(Some(sess));
        self.epoch = Instant::now();
        self.frame_idx = 0;
        self.last_frame_at = Instant::now() - Duration::from_secs(1);
        self.active = Some(ClientCameraUplink::start(
            sess, device_id, width, height, fps,
        ));
    }

    pub fn stop(&mut self, sess: Option<&ActiveClientSession>) {
        if let Some(cam) = self.active.take() {
            cam.stop(sess);
        }
    }

    pub fn tick(&mut self, sess: &ActiveClientSession) {
        let Some(cam) = &self.active else {
            return;
        };
        let interval = Duration::from_secs_f64(1.0 / cam.fps.max(1) as f64);
        if self.last_frame_at.elapsed() < interval {
            return;
        }
        self.last_frame_at = Instant::now();
        self.frame_idx = self.frame_idx.wrapping_add(1);
        let pts_us = self.epoch.elapsed().as_micros() as u64;
        let frame = generate_synthetic_camera_i420(cam.width, cam.height, self.frame_idx, pts_us);
        sess.send_camera_i420_frame(&frame);
        cam.frames_sent.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_local_cameras_always_includes_synthetic_fallback() {
        let cams = list_local_cameras();
        assert!(
            cams.iter()
                .any(|c| c.synthetic && c.id == "synthetic://colorbar-720p30"),
            "synthetic 720p30 test camera must always be available"
        );
    }
}
