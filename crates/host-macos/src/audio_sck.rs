use std::ffi::c_void;
use std::fs::OpenOptions;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::ptr;
use std::slice;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::{self, JoinHandle};

use core_graphics::display::CGDisplay;
use crossbeam_channel::{Receiver, Sender};
use prismlink_host_core::{AudioBackend, AudioStreamHandle, HostError, VirtualMicStatus};
use prismlink_media_common::{AudioCaptureConfig, AudioPcmFrame, VirtualMicConfig};
use tracing::{info, warn};

use crate::keymap::{COREAUDIO_SHM_MAGIC, COREAUDIO_SHM_RING_FRAMES, COREAUDIO_SHM_TOTAL_BYTES};
use crate::pipeline_sck_vt::{pl_sck_vt_create, pl_sck_vt_destroy};

const COREAUDIO_HAL_DRIVER_PATH: &str = "/Library/Audio/Plug-Ins/HAL/PrismLinkVirtualMic.driver";
const COREAUDIO_HAL_BIN_PATH: &str =
    "/Library/Audio/Plug-Ins/HAL/PrismLinkVirtualMic.driver/Contents/MacOS/PrismLinkVirtualMic";
const COREAUDIO_SHM_DIR: &str = "/Library/Application Support/PrismLink";
const COREAUDIO_SHM_PATH: &str = "/Library/Application Support/PrismLink/vmic.shm";

#[repr(C)]
struct PlVmicShmLayout {
    magic: u32,
    sample_rate: u32,
    write_idx: AtomicU32,
    read_idx: AtomicU32,
    samples: [f32; COREAUDIO_SHM_RING_FRAMES],
}

struct MacAudioHandle {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl MacAudioHandle {
    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl AudioStreamHandle for MacAudioHandle {
    fn stop(mut self: Box<Self>) {
        self.stop_inner();
    }
}

impl Drop for MacAudioHandle {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

struct SckAudioCbCtx {
    tx: Sender<AudioPcmFrame>,
    ts_48k: AtomicU32,
}

unsafe extern "C" fn on_sck_audio_pcm(
    userdata: *mut c_void,
    interleaved_pcm: *const f32,
    sample_count: u32,
    sample_rate: u32,
    channels: u16,
) {
    if userdata.is_null() || interleaved_pcm.is_null() || sample_count == 0 {
        return;
    }
    let ctx = unsafe { &*(userdata as *const SckAudioCbCtx) };
    let samples = unsafe { slice::from_raw_parts(interleaved_pcm, sample_count as usize) }.to_vec();
    let ch = channels.max(1);
    let frames = sample_count / u32::from(ch);
    let ts = ctx.ts_48k.fetch_add(frames, Ordering::Relaxed);
    let _ = ctx.tx.try_send(AudioPcmFrame {
        timestamp_48k: ts,
        sample_rate_hz: sample_rate.max(48_000),
        channels: ch,
        samples,
    });
}

/// macOS ScreenCaptureKit native system audio capture (zero third-party drivers) +
/// lock-free `mmap` CoreAudio user-space `AudioServerPlugIn` virtual microphone ring.
pub struct MacOsSckAudioBackend;

impl AudioBackend for MacOsSckAudioBackend {
    fn start_system_capture(
        &self,
        config: AudioCaptureConfig,
        pcm_tx: Sender<AudioPcmFrame>,
    ) -> Result<Box<dyn AudioStreamHandle>, HostError> {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let (init_tx, init_rx) = crossbeam_channel::bounded::<Result<(), String>>(1);

        let join = thread::Builder::new()
            .name("prismlink-macos-sck-audio".into())
            .spawn(move || {
                let mut cb_ctx = Box::new(SckAudioCbCtx {
                    tx: pcm_tx,
                    ts_48k: AtomicU32::new(0),
                });
                let main_id = CGDisplay::main().id;
                let raw = unsafe {
                    pl_sck_vt_create(
                        main_id,
                        160,
                        90,
                        10,
                        500,
                        1,
                        0,
                        0,
                        None,
                        ptr::null_mut(),
                        Some(on_sck_audio_pcm),
                        (&mut *cb_ctx as *mut SckAudioCbCtx).cast::<c_void>(),
                    )
                };
                if raw.is_null() {
                    let _ = init_tx.send(Err(
                        "ScreenCaptureKit native audio capture init failed (check Screen Recording permission)".into(),
                    ));
                    return;
                }
                let _ = init_tx.send(Ok(()));
                info!(
                    layout = ?config.layout,
                    sample_rate = config.sample_rate_hz,
                    "macOS ScreenCaptureKit native system audio capture active"
                );
                while !stop_bg.load(Ordering::Acquire) {
                    thread::sleep(std::time::Duration::from_millis(20));
                }
                unsafe { pl_sck_vt_destroy(raw) };
            })
            .map_err(HostError::Io)?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(Box::new(MacAudioHandle {
                stop,
                join: Some(join),
            })),
            Ok(Err(msg)) => Err(HostError::Audio(msg)),
            Err(_) => Err(HostError::Audio(
                "ScreenCaptureKit audio thread exited prematurely".into(),
            )),
        }
    }

    fn start_virtual_mic(
        &self,
        config: VirtualMicConfig,
        pcm_rx: Receiver<AudioPcmFrame>,
    ) -> Result<Box<dyn AudioStreamHandle>, HostError> {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();

        let join = thread::Builder::new()
            .name("prismlink-macos-vmic".into())
            .spawn(move || {
                use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
                let _ = std::fs::create_dir_all(COREAUDIO_SHM_DIR);
                let _ = std::fs::set_permissions(
                    COREAUDIO_SHM_DIR,
                    std::fs::Permissions::from_mode(0o755),
                );
                let my_uid = unsafe { libc::geteuid() };
                if let Ok(dir_meta) = std::fs::symlink_metadata(COREAUDIO_SHM_DIR)
                    && (dir_meta.mode() & 0o002) != 0
                {
                    warn!(
                        dir = COREAUDIO_SHM_DIR,
                        "Refusing world-writable CoreAudio SHM directory; re-run install-hal-plugin.sh"
                    );
                    return;
                }
                let shm_res = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .mode(0o644)
                    .custom_flags(libc::O_NOFOLLOW)
                    .open(COREAUDIO_SHM_PATH)
                    .and_then(|f| {
                        let meta = f.metadata()?;
                        if !meta.file_type().is_file() || meta.nlink() > 1 || meta.uid() != my_uid {
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::PermissionDenied,
                                "refusing non-regular, hardlinked, or foreign-owned SHM file",
                            ));
                        }
                        // Ensure `_coreaudiod` (uid 202) can open SHM `O_RDONLY` regardless of umask (H11).
                        let _ = f.set_permissions(std::fs::Permissions::from_mode(0o644));
                        f.set_len(COREAUDIO_SHM_TOTAL_BYTES as u64)?;
                        Ok(f)
                    });
                let shm_file = match shm_res {
                    Ok(f) => f,
                    Err(e) => {
                        warn!(error = %e, path = COREAUDIO_SHM_PATH, "Failed to open CoreAudio AudioServerPlugIn SHM ring");
                        return;
                    }
                };

                let ptr = unsafe {
                    libc::mmap(
                        ptr::null_mut(),
                        COREAUDIO_SHM_TOTAL_BYTES,
                        libc::PROT_READ | libc::PROT_WRITE,
                        libc::MAP_SHARED,
                        shm_file.as_raw_fd(),
                        0,
                    )
                };
                if ptr == libc::MAP_FAILED || ptr.is_null() {
                    warn!("mmap failed for CoreAudio AudioServerPlugIn SHM ring");
                    return;
                }
                let layout = unsafe { &mut *(ptr as *mut PlVmicShmLayout) };
                layout.magic = COREAUDIO_SHM_MAGIC;
                layout.sample_rate = config.sample_rate_hz;
                let mut write_idx = layout.write_idx.load(Ordering::Acquire);

                info!(
                    shm = COREAUDIO_SHM_PATH,
                    rate = config.sample_rate_hz,
                    "macOS CoreAudio AudioServerPlugIn atomic mmap SHM writer active"
                );
                while !stop_bg.load(Ordering::Acquire) {
                    if let Ok(frame) = pcm_rx.recv_timeout(std::time::Duration::from_millis(20)) {
                        for &sample in &frame.samples {
                            layout.samples[(write_idx as usize) % COREAUDIO_SHM_RING_FRAMES] =
                                sample;
                            write_idx = write_idx.wrapping_add(1);
                        }
                        layout.write_idx.store(write_idx, Ordering::Release);
                    }
                }
                // Clear SHM sample ring cleanly on shutdown so no stale voice tail can replay.
                layout.samples.fill(0.0);
                unsafe {
                    libc::munmap(ptr, COREAUDIO_SHM_TOTAL_BYTES);
                }
            })
            .map_err(HostError::Io)?;

        Ok(Box::new(MacAudioHandle {
            stop,
            join: Some(join),
        }))
    }

    fn check_virtual_mic_readiness(&self) -> VirtualMicStatus {
        if Path::new(COREAUDIO_HAL_BIN_PATH).is_file() {
            let shm_dir = Path::new(COREAUDIO_SHM_DIR);
            let shm_writable = if shm_dir.is_dir() {
                // SAFETY: `COREAUDIO_SHM_DIR` is a static NUL-free ASCII path; verify write+exec
                // permission for the current unprivileged user via `access(W_OK | X_OK)`.
                std::ffi::CString::new(COREAUDIO_SHM_DIR)
                    .ok()
                    .is_some_and(|c| unsafe {
                        libc::access(c.as_ptr(), libc::W_OK | libc::X_OK) == 0
                    })
            } else {
                std::fs::create_dir_all(shm_dir).is_ok()
            };
            if !shm_writable {
                return VirtualMicStatus::MissingDriver {
                    guidance: "PrismLinkVirtualMic.driver is installed, but /Library/Application Support/PrismLink is not writable; re-run install-hal-plugin.sh to prepare permissions".into(),
                };
            }
            VirtualMicStatus::Ready {
                device_name: "PrismLink Virtual Microphone (CoreAudio AudioServerPlugIn)".into(),
            }
        } else if Path::new(COREAUDIO_HAL_DRIVER_PATH).exists() {
            VirtualMicStatus::MissingDriver {
                guidance: "PrismLinkVirtualMic.driver bundle exists but Contents/MacOS/PrismLinkVirtualMic binary is missing; re-run install-hal-plugin.sh".into(),
            }
        } else {
            VirtualMicStatus::MissingDriver {
                guidance: "Install packaging/macos/PrismLinkAudioPlugin to /Library/Audio/Plug-Ins/HAL/PrismLinkVirtualMic.driver or use driverless ASR voice typing".into(),
            }
        }
    }
}
