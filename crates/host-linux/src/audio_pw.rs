use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::slice;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

use crossbeam_channel::{Receiver, Sender};
use prismlink_host_core::{AudioBackend, AudioStreamHandle, HostError, VirtualMicStatus};
use prismlink_media_common::{AudioCaptureConfig, AudioPcmFrame, VirtualMicConfig};
use tracing::{debug, info, warn};

#[repr(C)]
struct PlPwAudioCapOpaque {
    _private: [u8; 0],
}

#[repr(C)]
struct PlPwVirtualMicOpaque {
    _private: [u8; 0],
}

type PlAudioPcmCallback = unsafe extern "C" fn(*mut c_void, *const f32, u32);

unsafe extern "C" {
    fn pl_pw_audio_create(
        sample_rate: u32,
        channels: u32,
        frame_duration_ms: u32,
        cb: PlAudioPcmCallback,
        userdata: *mut c_void,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> *mut PlPwAudioCapOpaque;

    fn pl_pw_audio_iterate(cap: *mut PlPwAudioCapOpaque, timeout_ms: c_int) -> c_int;
    fn pl_pw_audio_destroy(cap: *mut PlPwAudioCapOpaque);

    fn pl_pw_vmic_create(
        device_name: *const c_char,
        sample_rate: u32,
        channels: u32,
        frame_duration_ms: u32,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> *mut PlPwVirtualMicOpaque;

    fn pl_pw_vmic_push_f32(vm: *mut PlPwVirtualMicOpaque, samples: *const f32, sample_count: u32);
    fn pl_pw_vmic_iterate(vm: *mut PlPwVirtualMicOpaque, timeout_ms: c_int) -> c_int;
    fn pl_pw_vmic_destroy(vm: *mut PlPwVirtualMicOpaque);
}

struct CallbackCtx {
    tx: Sender<AudioPcmFrame>,
    sample_rate: u32,
    channels: u16,
    timestamp_48k: u32,
}

unsafe extern "C" fn on_pw_audio_pcm(userdata: *mut c_void, samples: *const f32, count: u32) {
    if userdata.is_null() || samples.is_null() || count == 0 {
        return;
    }
    let ctx = unsafe { &mut *(userdata as *mut CallbackCtx) };
    let slice = unsafe { slice::from_raw_parts(samples, count as usize) };
    let frames = count / u32::from(ctx.channels.max(1));
    let pkt = AudioPcmFrame {
        timestamp_48k: ctx.timestamp_48k,
        sample_rate_hz: ctx.sample_rate,
        channels: ctx.channels,
        samples: slice.to_vec(),
    };
    ctx.timestamp_48k = ctx.timestamp_48k.wrapping_add(frames);
    let _ = ctx.tx.try_send(pkt);
}

struct PwAudioGuard(*mut PlPwAudioCapOpaque);
impl Drop for PwAudioGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { pl_pw_audio_destroy(self.0) };
            self.0 = std::ptr::null_mut();
        }
    }
}

struct PwAudioHandle {
    stop_flag: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl AudioStreamHandle for PwAudioHandle {
    fn stop(mut self: Box<Self>) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// PipeWire native Sink Monitor audio backend (2.0 / 5.1 / 7.1, zero third-party drivers).
pub struct PipeWireAudioBackend;

impl AudioBackend for PipeWireAudioBackend {
    fn start_system_capture(
        &self,
        config: AudioCaptureConfig,
        pcm_tx: Sender<AudioPcmFrame>,
    ) -> Result<Box<dyn AudioStreamHandle>, HostError> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = stop_flag.clone();
        let (init_tx, init_rx) = crossbeam_channel::bounded::<Result<(), String>>(1);

        let join = thread::Builder::new()
            .name("prismlink-pw-audio".into())
            .spawn(move || {
                let mut cb_ctx = Box::new(CallbackCtx {
                    tx: pcm_tx,
                    sample_rate: config.sample_rate_hz,
                    channels: config.layout.channels(),
                    timestamp_48k: 0,
                });
                let mut err_buf = [0 as c_char; 256];
                let raw = unsafe {
                    pl_pw_audio_create(
                        config.sample_rate_hz,
                        u32::from(config.layout.channels()),
                        u32::from(config.frame_duration_ms),
                        on_pw_audio_pcm,
                        (&mut *cb_ctx as *mut CallbackCtx).cast::<c_void>(),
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
                let _guard = PwAudioGuard(raw);
                let _ = init_tx.send(Ok(()));
                debug!(
                    channels = config.layout.channels(),
                    rate = config.sample_rate_hz,
                    "PipeWire system audio Sink Monitor running"
                );
                while !stop_clone.load(Ordering::Acquire) {
                    let rc = unsafe { pl_pw_audio_iterate(raw, 20) };
                    if rc < 0 {
                        warn!(rc, "PipeWire audio loop error");
                        break;
                    }
                }
            })
            .map_err(HostError::Io)?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Box::new(PwAudioHandle {
                stop_flag,
                join: Some(join),
            })),
            Ok(Err(msg)) => Err(HostError::Audio(format!(
                "PipeWire system audio init failed: {msg}"
            ))),
            Err(_) => Err(HostError::Audio(
                "PipeWire system audio thread terminated during init".into(),
            )),
        }
    }

    fn start_virtual_mic(
        &self,
        config: VirtualMicConfig,
        pcm_rx: Receiver<AudioPcmFrame>,
    ) -> Result<Box<dyn AudioStreamHandle>, HostError> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = stop_flag.clone();
        let (init_tx, init_rx) = crossbeam_channel::bounded::<Result<(), String>>(1);

        let join = thread::Builder::new()
            .name("prismlink-pw-vmic".into())
            .spawn(move || {
                let name_c = CString::new(config.device_name.as_str())
                    .unwrap_or_else(|_| CString::new("PrismLink Virtual Microphone").unwrap());
                let mut err_buf = [0 as c_char; 256];
                let raw = unsafe {
                    pl_pw_vmic_create(
                        name_c.as_ptr(),
                        config.sample_rate_hz,
                        u32::from(config.channels.max(1)),
                        u32::from(config.frame_duration_ms.max(10)),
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
                struct PwVmicGuard(*mut PlPwVirtualMicOpaque);
                impl Drop for PwVmicGuard {
                    fn drop(&mut self) {
                        if !self.0.is_null() {
                            unsafe { pl_pw_vmic_destroy(self.0) };
                            self.0 = std::ptr::null_mut();
                        }
                    }
                }
                let _guard = PwVmicGuard(raw);
                let _ = init_tx.send(Ok(()));
                info!(
                    device = %config.device_name,
                    rate = config.sample_rate_hz,
                    channels = config.channels,
                    "PipeWire Audio/Source/Virtual microphone active"
                );
                while !stop_clone.load(Ordering::Acquire) {
                    while let Ok(frame) = pcm_rx.try_recv() {
                        if !frame.samples.is_empty() {
                            unsafe {
                                pl_pw_vmic_push_f32(
                                    raw,
                                    frame.samples.as_ptr(),
                                    frame.samples.len() as u32,
                                );
                            }
                        }
                    }
                    let rc = unsafe { pl_pw_vmic_iterate(raw, 10) };
                    if rc < 0 {
                        warn!(rc, "PipeWire virtual mic loop error");
                        break;
                    }
                }
            })
            .map_err(HostError::Io)?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Box::new(PwAudioHandle {
                stop_flag,
                join: Some(join),
            })),
            Ok(Err(msg)) => Err(HostError::Audio(format!(
                "PipeWire virtual mic init failed: {msg}"
            ))),
            Err(_) => Err(HostError::Audio(
                "PipeWire virtual mic thread terminated during init".into(),
            )),
        }
    }

    fn check_virtual_mic_readiness(&self) -> VirtualMicStatus {
        VirtualMicStatus::Ready {
            device_name: "PrismLink Virtual Microphone (PipeWire Audio/Source/Virtual)".into(),
        }
    }

    fn list_output_devices(&self) -> Vec<String> {
        enumerate_pactl_nodes("sinks")
    }

    fn list_input_devices(&self) -> Vec<String> {
        enumerate_pactl_nodes("sources")
    }
}

fn enumerate_pactl_nodes(kind: &str) -> Vec<String> {
    let mut devices = vec!["auto".to_owned()];
    if let Ok(out) = std::process::Command::new("pactl")
        .args(["list", "short", kind])
        .output()
        && out.status.success()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if let Some(name) = line.split('\t').nth(1) {
                let trimmed = name.trim();
                if !trimmed.is_empty() && !devices.iter().any(|d| d == trimmed) {
                    devices.push(trimmed.to_owned());
                }
            }
        }
    }
    devices
}
