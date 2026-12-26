use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use prismlink_client_core::ActiveClientSession;
use prismlink_media_common::{CameraFrameI420, generate_synthetic_camera_i420};
#[cfg(not(target_os = "linux"))]
use tracing::info;
#[cfg(target_os = "linux")]
use tracing::{info, warn};

#[cfg(target_os = "linux")]
mod v4l2_ffi {
    use std::ffi::c_char;

    #[repr(C)]
    pub struct PlV4l2Cam {
        _private: [u8; 0],
    }

    pub const PL_V4L2_FMT_YUYV: i32 = 1;
    pub const PL_V4L2_FMT_NV12: i32 = 2;

    unsafe extern "C" {
        pub fn pl_v4l2_open(
            dev_path: *const c_char,
            req_w: u32,
            req_h: u32,
            out_w: *mut u32,
            out_h: *mut u32,
            out_bytesperline: *mut u32,
            out_fmt_kind: *mut i32,
        ) -> *mut PlV4l2Cam;

        pub fn pl_v4l2_grab_frame(
            cam: *mut PlV4l2Cam,
            dst: *mut u8,
            dst_cap: usize,
            timeout_ms: i32,
        ) -> i32;

        pub fn pl_v4l2_close(cam: *mut PlV4l2Cam);
    }
}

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

/// Convert packed YUYV (4:2:2 `Y0 U0 Y1 V0`) buffer (`src_w x src_h`) into planar I420 (`dst_w x dst_h`).
#[cfg_attr(not(test), allow(dead_code))]
pub fn yuyv_to_i420(
    yuyv: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    pts_us: u64,
) -> CameraFrameI420 {
    yuyv_to_i420_strided(
        yuyv,
        src_w,
        src_h,
        src_w.saturating_mul(2),
        dst_w,
        dst_h,
        pts_us,
    )
}

/// Stride-aware YUYV -> planar I420 converter (handles V4L2 `bytesperline` padding).
pub fn yuyv_to_i420_strided(
    yuyv: &[u8],
    src_w: u32,
    src_h: u32,
    src_bytesperline: u32,
    dst_w: u32,
    dst_h: u32,
    pts_us: u64,
) -> CameraFrameI420 {
    let dw = (dst_w.max(2) & !1) as usize;
    let dh = (dst_h.max(2) & !1) as usize;
    let sw = src_w.max(2) as usize;
    let sh = src_h.max(2) as usize;
    let y_len = dw * dh;
    let uv_w = dw / 2;
    let uv_h = dh / 2;
    let uv_len = uv_w * uv_h;
    let mut y_plane = vec![16u8; y_len];
    let mut u_plane = vec![128u8; uv_len];
    let mut v_plane = vec![128u8; uv_len];
    let stride = (src_bytesperline as usize).max(sw * 2);
    if yuyv.len() < stride * (sh - 1) + sw * 2 {
        return CameraFrameI420 {
            width: dw as u32,
            height: dh as u32,
            pts_us,
            y_plane: y_plane.into(),
            u_plane: u_plane.into(),
            v_plane: v_plane.into(),
        };
    }

    for dy in 0..dh {
        let sy = (dy * sh) / dh;
        let row_off = sy * stride;
        let dst_row = dy * dw;
        for dx in 0..dw {
            let sx = (dx * sw) / dw;
            let pair_off = row_off + (sx & !1) * 2;
            y_plane[dst_row + dx] = if (sx & 1) == 0 {
                yuyv[pair_off]
            } else {
                yuyv[pair_off + 2]
            };
        }
    }
    for cy in 0..uv_h {
        let sy = ((cy * 2) * sh) / dh;
        let row_off = sy * stride;
        let uv_row = cy * uv_w;
        for cx in 0..uv_w {
            let sx = ((cx * 2) * sw) / dw;
            let pair_off = row_off + (sx & !1) * 2;
            u_plane[uv_row + cx] = yuyv[pair_off + 1];
            v_plane[uv_row + cx] = yuyv[pair_off + 3];
        }
    }

    CameraFrameI420 {
        width: dw as u32,
        height: dh as u32,
        pts_us,
        y_plane: y_plane.into(),
        u_plane: u_plane.into(),
        v_plane: v_plane.into(),
    }
}

/// Convert semi-planar NV12 (`Y` + interleaved `UV`) buffer (`src_w x src_h`) into planar I420 (`dst_w x dst_h`).
#[cfg_attr(not(test), allow(dead_code))]
pub fn nv12_to_i420(
    nv12: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    pts_us: u64,
) -> CameraFrameI420 {
    nv12_to_i420_strided(nv12, src_w, src_h, src_w, dst_w, dst_h, pts_us)
}

/// Stride-aware NV12 -> planar I420 converter (handles V4L2 `bytesperline` padding).
pub fn nv12_to_i420_strided(
    nv12: &[u8],
    src_w: u32,
    src_h: u32,
    src_bytesperline: u32,
    dst_w: u32,
    dst_h: u32,
    pts_us: u64,
) -> CameraFrameI420 {
    let dw = (dst_w.max(2) & !1) as usize;
    let dh = (dst_h.max(2) & !1) as usize;
    let sw = src_w.max(2) as usize;
    let sh = src_h.max(2) as usize;
    let y_len = dw * dh;
    let uv_w = dw / 2;
    let uv_h = dh / 2;
    let uv_len = uv_w * uv_h;
    let mut y_plane = vec![16u8; y_len];
    let mut u_plane = vec![128u8; uv_len];
    let mut v_plane = vec![128u8; uv_len];
    let stride = (src_bytesperline as usize).max(sw);
    let src_y_len = stride * sh;
    let src_uv_h = sh / 2;
    if nv12.len() < src_y_len + stride * (src_uv_h.saturating_sub(1)) + (sw & !1) {
        return CameraFrameI420 {
            width: dw as u32,
            height: dh as u32,
            pts_us,
            y_plane: y_plane.into(),
            u_plane: u_plane.into(),
            v_plane: v_plane.into(),
        };
    }

    for dy in 0..dh {
        let sy = (dy * sh) / dh;
        let src_row = sy * stride;
        let dst_row = dy * dw;
        for dx in 0..dw {
            let sx = (dx * sw) / dw;
            y_plane[dst_row + dx] = nv12[src_row + sx];
        }
    }
    for cy in 0..uv_h {
        let sy = (cy * src_uv_h) / uv_h;
        let src_uv_row = src_y_len + sy * stride;
        let dst_uv_row = cy * uv_w;
        for cx in 0..uv_w {
            let sx = ((cx * (sw / 2)) / uv_w) * 2;
            u_plane[dst_uv_row + cx] = nv12[src_uv_row + sx];
            v_plane[dst_uv_row + cx] = nv12[src_uv_row + sx + 1];
        }
    }

    CameraFrameI420 {
        width: dw as u32,
        height: dh as u32,
        pts_us,
        y_plane: y_plane.into(),
        u_plane: u_plane.into(),
        v_plane: v_plane.into(),
    }
}

#[cfg(target_os = "linux")]
fn try_spawn_v4l2_capture(
    device_id: &str,
    req_w: u32,
    req_h: u32,
    send_w: u32,
    send_h: u32,
    stop_flag: Arc<AtomicBool>,
    latest_frame: Arc<Mutex<Option<CameraFrameI420>>>,
) -> Option<(String, JoinHandle<()>)> {
    if device_id.starts_with("synthetic") {
        return None;
    }
    let candidates: Vec<String> = if device_id == "auto" || device_id.trim().is_empty() {
        list_local_cameras()
            .into_iter()
            .filter(|c| !c.synthetic && c.id.starts_with("/dev/video"))
            .map(|c| c.id)
            .collect()
    } else if device_id.starts_with("/dev/video") {
        vec![device_id.to_owned()]
    } else {
        Vec::new()
    };

    for dev_path in candidates {
        let Ok(c_path) = std::ffi::CString::new(dev_path.as_str()) else {
            continue;
        };
        let mut actual_w = 0u32;
        let mut actual_h = 0u32;
        let mut actual_bpl = 0u32;
        let mut fmt_kind = 0i32;
        // SAFETY: `pl_v4l2_open` validates capabilities, sets YUYV/NV12, maps buffers, and starts V4L2 capture.
        let cam_ptr = unsafe {
            v4l2_ffi::pl_v4l2_open(
                c_path.as_ptr(),
                req_w.clamp(320, 1280),
                req_h.clamp(240, 720),
                &mut actual_w,
                &mut actual_h,
                &mut actual_bpl,
                &mut fmt_kind,
            )
        };
        if cam_ptr.is_null() {
            continue;
        }
        let cam_addr = cam_ptr as usize;
        let dev_label = dev_path.clone();
        let fmt_label = match fmt_kind {
            v4l2_ffi::PL_V4L2_FMT_YUYV => "YUYV",
            v4l2_ffi::PL_V4L2_FMT_NV12 => "NV12",
            _ => "RAW",
        };
        info!(
            device = %dev_label,
            capture = format_args!("{actual_w}x{actual_h} {fmt_label}"),
            wire = format_args!("{send_w}x{send_h} I420"),
            "Physical V4L2 webcam capture started"
        );
        let stop_clone = stop_flag.clone();
        let latest_clone = latest_frame.clone();
        let handle = std::thread::Builder::new()
            .name("prismlink-v4l2-cam".into())
            .spawn(move || {
                let ptr = cam_addr as *mut v4l2_ffi::PlV4l2Cam;
                let max_frame_bytes = (actual_bpl.max(actual_w * 2) as usize) * (actual_h as usize) * 2 + 4096;
                let mut raw = vec![0u8; max_frame_bytes];
                let epoch = Instant::now();
                let mut consecutive_errs = 0u32;
                while !stop_clone.load(Ordering::Acquire) {
                    // SAFETY: `ptr` is exclusively owned by this capture thread until `pl_v4l2_close`.
                    let n = unsafe {
                        v4l2_ffi::pl_v4l2_grab_frame(ptr, raw.as_mut_ptr(), raw.len(), 100)
                    };
                    if n > 0 {
                        consecutive_errs = 0;
                        let pts_us = epoch.elapsed().as_micros() as u64;
                        let frame = if fmt_kind == v4l2_ffi::PL_V4L2_FMT_YUYV {
                            yuyv_to_i420_strided(
                                &raw[..n as usize],
                                actual_w,
                                actual_h,
                                actual_bpl,
                                send_w,
                                send_h,
                                pts_us,
                            )
                        } else {
                            nv12_to_i420_strided(
                                &raw[..n as usize],
                                actual_w,
                                actual_h,
                                actual_bpl,
                                send_w,
                                send_h,
                                pts_us,
                            )
                        };
                        if let Ok(mut guard) = latest_clone.lock() {
                            *guard = Some(frame);
                        }
                    } else if n < 0 {
                        consecutive_errs += 1;
                        if consecutive_errs >= 5 {
                            warn!(device = %dev_path, "V4L2 webcam stream lost; falling back to synthetic source");
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
                // SAFETY: Release V4L2 buffers and close fd cleanly before thread exit.
                unsafe {
                    v4l2_ffi::pl_v4l2_close(ptr);
                }
            })
            .ok();
        if let Some(j) = handle {
            return Some((dev_label, j));
        }
        // SAFETY: Thread spawn failed; close handle immediately.
        unsafe {
            v4l2_ffi::pl_v4l2_close(cam_ptr);
        }
    }
    None
}

/// Client-side camera uplink worker pushing real V4L2 webcam frames (Linux) or synthetic
/// color-bar fallback frames over encrypted UDP `ChannelId::CameraUplink` -> Host PipeWire `Video/Source`.
pub struct ClientCameraUplink {
    stop_flag: Arc<AtomicBool>,
    frames_sent: Arc<AtomicU64>,
    latest_v4l2: Arc<Mutex<Option<CameraFrameI420>>>,
    width: u32,
    height: u32,
    fps: u32,
    join: Option<JoinHandle<()>>,
}

impl ClientCameraUplink {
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
        let latest_v4l2 = Arc::new(Mutex::new(None));

        // Raw I420 stream fits cleanly in UDP MTU chunks at 320x180 (~86 KB/frame);
        // Host PipeWire `Video/Source` outputs the full requested `out_w x out_h` resolution.
        let send_w: u32 = 320;
        let send_h: u32 = 180;
        let send_fps = out_fps.min(15);

        #[cfg(target_os = "linux")]
        let v4l2_started = try_spawn_v4l2_capture(
            device_id,
            out_w,
            out_h,
            send_w,
            send_h,
            stop_flag.clone(),
            latest_v4l2.clone(),
        );
        #[cfg(not(target_os = "linux"))]
        let v4l2_started: Option<(String, JoinHandle<()>)> = None;

        let (source_label, join) = match v4l2_started {
            Some((dev, handle)) => (format!("v4l2:{dev}"), Some(handle)),
            None => (format!("synthetic ({device_id})"), None),
        };

        info!(
            source = %source_label,
            target = format_args!("{out_w}x{out_h}@{out_fps}"),
            wire = format_args!("{send_w}x{send_h}@{send_fps} I420"),
            "Client camera uplink enabled"
        );

        Self {
            stop_flag,
            frames_sent,
            latest_v4l2,
            width: send_w,
            height: send_h,
            fps: send_fps,
            join,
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

impl Drop for ClientCameraUplink {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// Non-blocking main-loop driver for camera uplink so `ActiveClientSession` stays cleanly owned
/// by the event loop without locking or extra Arcs!
pub struct CameraUplinkPumper {
    active: Option<ClientCameraUplink>,
    last_frame_at: Option<Instant>,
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
            last_frame_at: None,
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
        self.last_frame_at = None;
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
        if self.last_frame_at.is_some_and(|t| t.elapsed() < interval) {
            return;
        }
        self.last_frame_at = Some(Instant::now());
        self.frame_idx = self.frame_idx.wrapping_add(1);
        let pts_us = self.epoch.elapsed().as_micros() as u64;
        let v4l2_frame = cam.latest_v4l2.lock().ok().and_then(|mut g| g.take());
        let frame = v4l2_frame.unwrap_or_else(|| {
            generate_synthetic_camera_i420(cam.width, cam.height, self.frame_idx, pts_us)
        });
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

    #[test]
    fn yuyv_and_nv12_converters_produce_exact_i420_planes() {
        // 4x2 YUYV frame with uniform Y=200, U=90, V=210
        let mut yuyv = Vec::with_capacity(4 * 2 * 2);
        for _ in 0..(2 * 2) {
            yuyv.extend_from_slice(&[200, 90, 200, 210]);
        }
        let i420_a = yuyv_to_i420(&yuyv, 4, 2, 4, 2, 1234);
        assert_eq!(i420_a.y_plane.len(), 8);
        assert_eq!(i420_a.u_plane.len(), 2);
        assert_eq!(i420_a.v_plane.len(), 2);
        assert!(i420_a.y_plane.iter().all(|&y| y == 200));
        assert!(i420_a.u_plane.iter().all(|&u| u == 90));
        assert!(i420_a.v_plane.iter().all(|&v| v == 210));

        // 4x2 NV12 frame with Y=150, U=64, V=192
        let mut nv12 = vec![150u8; 8];
        nv12.extend_from_slice(&[64, 192, 64, 192]);
        let i420_b = nv12_to_i420(&nv12, 4, 2, 4, 2, 5678);
        assert_eq!(i420_b.y_plane.len(), 8);
        assert_eq!(i420_b.u_plane.len(), 2);
        assert_eq!(i420_b.v_plane.len(), 2);
        assert!(i420_b.y_plane.iter().all(|&y| y == 150));
        assert!(i420_b.u_plane.iter().all(|&u| u == 64));
        assert!(i420_b.v_plane.iter().all(|&v| v == 192));
    }
}
