use std::cell::UnsafeCell;
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::slice;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
        target_object: *const c_char,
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

/// Pre-allocated lock-free SPSC float ring bridging PipeWire's RT audio callback to the non-RT
/// pump thread with ZERO heap allocations and ZERO mutexes on the real-time thread.
const AUDIO_RT_RING_CAP: usize = 65_536; // Power of 2 (~170 ms at 48kHz 8ch)

struct SpscAudioRing {
    buf: Box<[UnsafeCell<f32>]>,
    write_pos: AtomicUsize,
    read_pos: AtomicUsize,
    channels: usize,
}

// SAFETY: Single producer (PipeWire RT callback) writes only within [write_pos, read_pos+cap)
// and publishes via Release; single consumer (prismlink-pw-audio thread) reads via Acquire.
unsafe impl Sync for SpscAudioRing {}

impl SpscAudioRing {
    fn new(channels: usize) -> Self {
        let buf: Vec<UnsafeCell<f32>> = (0..AUDIO_RT_RING_CAP)
            .map(|_| UnsafeCell::new(0.0))
            .collect();
        Self {
            buf: buf.into_boxed_slice(),
            write_pos: AtomicUsize::new(0),
            read_pos: AtomicUsize::new(0),
            channels: channels.max(1),
        }
    }

    #[inline]
    fn is_empty(&self) -> bool {
        let w = self.write_pos.load(Ordering::Acquire);
        let r = self.read_pos.load(Ordering::Acquire);
        w.wrapping_sub(r) < self.channels
    }

    #[inline]
    fn push_rt(&self, samples: &[f32]) {
        let mask = AUDIO_RT_RING_CAP - 1;
        let mut w = self.write_pos.load(Ordering::Relaxed);
        let r = self.read_pos.load(Ordering::Acquire);
        let avail_space = AUDIO_RT_RING_CAP.saturating_sub(w.wrapping_sub(r) + 1);
        let to_write = ((samples.len().min(avail_space)) / self.channels) * self.channels;
        for &s in &samples[..to_write] {
            unsafe {
                *self.buf[w & mask].get() = s;
            }
            w = w.wrapping_add(1);
        }
        self.write_pos.store(w, Ordering::Release);
    }

    #[inline]
    fn drain_into(&self, out: &mut Vec<f32>, max_samples: usize) {
        let mask = AUDIO_RT_RING_CAP - 1;
        let w = self.write_pos.load(Ordering::Acquire);
        let mut r = self.read_pos.load(Ordering::Relaxed);
        let avail = ((w.wrapping_sub(r).min(max_samples)) / self.channels) * self.channels;
        if avail == 0 {
            return;
        }
        out.reserve(avail);
        for _ in 0..avail {
            let s = unsafe { *self.buf[r & mask].get() };
            out.push(s);
            r = r.wrapping_add(1);
        }
        self.read_pos.store(r, Ordering::Release);
    }
}

struct CallbackCtx {
    ring: Arc<SpscAudioRing>,
}

unsafe extern "C" fn on_pw_audio_pcm(userdata: *mut c_void, samples: *const f32, count: u32) {
    if userdata.is_null() || samples.is_null() || count == 0 {
        return;
    }
    let ctx = unsafe { &*(userdata as *const CallbackCtx) };
    let slice = unsafe { slice::from_raw_parts(samples, count as usize) };
    ctx.ring.push_rt(slice);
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

impl PwAudioHandle {
    fn stop_inner(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for PwAudioHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

impl AudioStreamHandle for PwAudioHandle {
    fn stop(mut self: Box<Self>) {
        self.stop_inner();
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
                let channels = config.layout.channels().max(1);
                let ring = Arc::new(SpscAudioRing::new(usize::from(channels)));
                let mut cb_ctx = Box::new(CallbackCtx { ring: ring.clone() });
                let mut timestamp_48k: u32 = 0;
                let mut err_buf = [0 as c_char; 256];
                let target_c = config
                    .preferred_device
                    .as_deref()
                    .filter(|s| !s.trim().is_empty() && !s.eq_ignore_ascii_case("auto"))
                    .and_then(|s| CString::new(s).ok());
                let raw = unsafe {
                    pl_pw_audio_create(
                        config.sample_rate_hz,
                        u32::from(channels),
                        u32::from(config.frame_duration_ms),
                        target_c.as_ref().map_or(std::ptr::null(), |c| c.as_ptr()),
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
                    channels,
                    rate = config.sample_rate_hz,
                    "PipeWire system audio Sink Monitor running (zero-alloc RT SPSC ring)"
                );
                let chunk_cap = ((config.sample_rate_hz as usize
                    * config.frame_duration_ms.max(5) as usize)
                    / 1000)
                    .max(240)
                    * usize::from(channels);
                while !stop_clone.load(Ordering::Acquire) {
                    let rc = unsafe { pl_pw_audio_iterate(raw, 5) };
                    if rc < 0 {
                        warn!(rc, "PipeWire audio loop error");
                        break;
                    }
                    if ring.is_empty() {
                        continue;
                    }
                    let mut samples = Vec::new();
                    ring.drain_into(&mut samples, chunk_cap * 4);
                    // Preserve channel alignment
                    let rem = samples.len() % usize::from(channels);
                    if rem != 0 {
                        samples.truncate(samples.len() - rem);
                    }
                    if !samples.is_empty() {
                        let frames = (samples.len() / usize::from(channels)) as u32;
                        let pkt = AudioPcmFrame {
                            timestamp_48k,
                            sample_rate_hz: config.sample_rate_hz,
                            channels,
                            samples,
                        };
                        timestamp_48k = timestamp_48k.wrapping_add(frames);
                        let _ = pcm_tx.try_send(pkt);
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
                    match pcm_rx.recv_timeout(std::time::Duration::from_millis(20)) {
                        Ok(frame) => {
                            if !frame.samples.is_empty() {
                                unsafe {
                                    pl_pw_vmic_push_f32(
                                        raw,
                                        frame.samples.as_ptr(),
                                        frame.samples.len() as u32,
                                    );
                                }
                            }
                            // Immediately drain any additional queued frames without sleeping
                            while let Ok(extra) = pcm_rx.try_recv() {
                                if !extra.samples.is_empty() {
                                    unsafe {
                                        pl_pw_vmic_push_f32(
                                            raw,
                                            extra.samples.as_ptr(),
                                            extra.samples.len() as u32,
                                        );
                                    }
                                }
                            }
                        }
                        Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                            if unsafe { pl_pw_vmic_iterate(raw, 0) } < 0 {
                                warn!("PipeWire virtual mic loop terminated");
                                break;
                            }
                        }
                        Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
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
