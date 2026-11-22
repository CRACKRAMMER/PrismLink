use std::ffi::{CStr, CString, c_char, c_int};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};

use crossbeam_channel::{Sender, TrySendError};
use prismlink_host_core::{HostError, VirtualCameraBackend, VirtualCameraStatus};
use prismlink_media_common::{CameraFrameI420, VideoCodec};
use tracing::{info, warn};

#[repr(C)]
struct PlPwVirtualCameraOpaque {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn pl_pw_vcam_create(
        device_name: *const c_char,
        width: u32,
        height: u32,
        fps: u32,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> *mut PlPwVirtualCameraOpaque;

    fn pl_pw_vcam_push_i420(
        cam: *mut PlPwVirtualCameraOpaque,
        src_w: u32,
        src_h: u32,
        y_plane: *const u8,
        u_plane: *const u8,
        v_plane: *const u8,
    ) -> c_int;

    fn pl_pw_vcam_push_h264(
        cam: *mut PlPwVirtualCameraOpaque,
        data: *const u8,
        len: usize,
        pts_us: i64,
    ) -> c_int;

    fn pl_pw_vcam_iterate(cam: *mut PlPwVirtualCameraOpaque, timeout_ms: c_int) -> c_int;
    fn pl_pw_vcam_destroy(cam: *mut PlPwVirtualCameraOpaque);
}

enum CameraInputPacket {
    I420(CameraFrameI420),
    H264 { payload: Vec<u8>, pts_us: u64 },
}

struct RunningVirtualCamera {
    stop_flag: Arc<AtomicBool>,
    tx: Sender<CameraInputPacket>,
    join: Option<JoinHandle<()>>,
}

impl RunningVirtualCamera {
    fn stop(mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// Zero-`sudo` Linux PipeWire user-space Virtual Camera (`Video/Source`).
///
/// Publishes `"PrismLink Virtual Camera"` to PipeWire so Zoom, Discord, OBS, Firefox/Chromium,
/// and `pw-dump` see a native camera node without `v4l2loopback` or root privileges.
/// Strictly obeys Guardrail #3: when zero consumers are attached, frames are silently dropped
/// without blocking or spamming logs.
pub struct PipeWireVirtualCamera {
    device_name: String,
    running: Mutex<Option<RunningVirtualCamera>>,
    frames_pushed: Arc<AtomicU64>,
}

impl Default for PipeWireVirtualCamera {
    fn default() -> Self {
        Self::new()
    }
}

impl PipeWireVirtualCamera {
    pub fn new() -> Self {
        Self {
            device_name: "PrismLink Virtual Camera".to_owned(),
            running: Mutex::new(None),
            frames_pushed: Arc::new(AtomicU64::new(0)),
        }
    }

    fn pipewire_socket_available() -> bool {
        if let Ok(remote) = std::env::var("PIPEWIRE_REMOTE")
            && !remote.is_empty()
        {
            return true;
        }
        if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
            let sock = PathBuf::from(xdg).join("pipewire-0");
            return sock.exists();
        }
        false
    }
}

impl VirtualCameraBackend for PipeWireVirtualCamera {
    fn is_supported(&self) -> bool {
        Self::pipewire_socket_available()
    }

    fn status(&self) -> VirtualCameraStatus {
        if self.is_supported() {
            VirtualCameraStatus::Ready {
                device_name: self.device_name.clone(),
            }
        } else {
            VirtualCameraStatus::Unsupported {
                guidance: "PipeWire session socket ($XDG_RUNTIME_DIR/pipewire-0) not detected"
                    .to_owned(),
            }
        }
    }

    fn start(&self, width: u32, height: u32, fps: u32) -> Result<(), HostError> {
        let mut guard = self.running.lock().unwrap();
        if let Some(prev) = guard.take() {
            prev.stop();
        }

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = stop_flag.clone();
        let frames_counter = self.frames_pushed.clone();
        let dev_name = self.device_name.clone();
        let (tx, rx) = crossbeam_channel::bounded::<CameraInputPacket>(2);
        let (init_tx, init_rx) = crossbeam_channel::bounded::<Result<(), String>>(1);

        let join = thread::Builder::new()
            .name("prismlink-pw-vcam".into())
            .spawn(move || {
                let c_name = CString::new(dev_name.as_str())
                    .unwrap_or_else(|_| CString::new("PrismLink Virtual Camera").unwrap());
                let mut err_buf = [0 as c_char; 256];
                let raw = unsafe {
                    pl_pw_vcam_create(
                        c_name.as_ptr(),
                        width,
                        height,
                        fps,
                        err_buf.as_mut_ptr(),
                        err_buf.len(),
                    )
                };
                if raw.is_null() {
                    let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                        .to_string_lossy()
                        .into_owned();
                    let _ = init_tx.send(Err(msg));
                    return;
                }
                struct PwVcamGuard(*mut PlPwVirtualCameraOpaque);
                impl Drop for PwVcamGuard {
                    fn drop(&mut self) {
                        if !self.0.is_null() {
                            unsafe { pl_pw_vcam_destroy(self.0) };
                            self.0 = std::ptr::null_mut();
                        }
                    }
                }
                let _guard = PwVcamGuard(raw);
                let _ = init_tx.send(Ok(()));
                info!(
                    device = %dev_name,
                    width,
                    height,
                    fps,
                    "PipeWire user-space Video/Source virtual camera active"
                );

                while !stop_clone.load(Ordering::Acquire) {
                    // Drain to latest frame so consumer never lags behind
                    let mut latest: Option<CameraInputPacket> = None;
                    while let Ok(pkt) = rx.try_recv() {
                        latest = Some(pkt);
                    }
                    if let Some(pkt) = latest {
                        match pkt {
                            CameraInputPacket::I420(f) => {
                                let rc = unsafe {
                                    pl_pw_vcam_push_i420(
                                        raw,
                                        f.width,
                                        f.height,
                                        f.y_plane.as_ptr(),
                                        f.u_plane.as_ptr(),
                                        f.v_plane.as_ptr(),
                                    )
                                };
                                if rc == 0 {
                                    frames_counter.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                            CameraInputPacket::H264 { payload, pts_us } => {
                                let rc = unsafe {
                                    pl_pw_vcam_push_h264(
                                        raw,
                                        payload.as_ptr(),
                                        payload.len(),
                                        pts_us as i64,
                                    )
                                };
                                if rc > 0 {
                                    frames_counter.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                        }
                    }
                    let rc = unsafe { pl_pw_vcam_iterate(raw, 10) };
                    if rc < 0 {
                        warn!(rc, "PipeWire virtual camera loop error");
                        break;
                    }
                }
            })
            .map_err(HostError::Io)?;

        match init_rx.recv() {
            Ok(Ok(())) => {
                *guard = Some(RunningVirtualCamera {
                    stop_flag,
                    tx,
                    join: Some(join),
                });
                Ok(())
            }
            Ok(Err(msg)) => Err(HostError::Capture(format!(
                "PipeWire virtual camera init failed: {msg}"
            ))),
            Err(_) => Err(HostError::Capture(
                "PipeWire virtual camera thread exited during init".into(),
            )),
        }
    }

    fn push_frame_i420(&self, frame: &CameraFrameI420) -> Result<(), HostError> {
        let guard = self.running.lock().unwrap();
        let Some(active) = guard.as_ref() else {
            return Ok(());
        };
        match active.tx.try_send(CameraInputPacket::I420(frame.clone())) {
            Ok(()) | Err(TrySendError::Full(_)) => Ok(()),
            Err(TrySendError::Disconnected(_)) => Ok(()),
        }
    }

    fn push_encoded_packet(
        &self,
        codec: VideoCodec,
        payload: &[u8],
        pts_us: u64,
    ) -> Result<(), HostError> {
        if codec != VideoCodec::H264 || payload.is_empty() {
            return Ok(());
        }
        let guard = self.running.lock().unwrap();
        let Some(active) = guard.as_ref() else {
            return Ok(());
        };
        match active.tx.try_send(CameraInputPacket::H264 {
            payload: payload.to_vec(),
            pts_us,
        }) {
            Ok(()) | Err(TrySendError::Full(_)) => Ok(()),
            Err(TrySendError::Disconnected(_)) => Ok(()),
        }
    }

    fn stop(&self) {
        if let Some(active) = self.running.lock().unwrap().take() {
            active.stop();
        }
    }

    fn frames_pushed(&self) -> u64 {
        self.frames_pushed.load(Ordering::Relaxed)
    }
}

impl Drop for PipeWireVirtualCamera {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prismlink_media_common::generate_synthetic_camera_i420;
    use std::time::Duration;

    #[test]
    fn pipewire_virtual_camera_zero_consumer_safety_and_i420_push() {
        let cam = PipeWireVirtualCamera::new();
        if !cam.is_supported() {
            return;
        }
        cam.start(640, 360, 30)
            .expect("PipeWire user-space Video/Source should start without sudo");
        for i in 0..5u32 {
            let f = generate_synthetic_camera_i420(640, 360, i, u64::from(i) * 33_333);
            cam.push_frame_i420(&f).unwrap();
            std::thread::sleep(Duration::from_millis(18));
        }
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            cam.frames_pushed() >= 3,
            "expected >= 3 synthetic I420 frames processed with zero consumers, got {}",
            cam.frames_pushed()
        );
        cam.stop();
    }
}
