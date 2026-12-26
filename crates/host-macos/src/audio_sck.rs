use std::ffi::c_void;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use core_graphics::display::CGDisplay;
use crossbeam_channel::{Receiver, Sender};
use prismlink_host_core::{AudioBackend, AudioStreamHandle, HostError, VirtualMicStatus};
use prismlink_media_common::{AudioCaptureConfig, AudioPcmFrame, VirtualMicConfig};
use tracing::info;

use crate::keymap::COREAUDIO_SHM_TOTAL_BYTES;
use crate::pipeline_sck_vt::{pl_sck_vt_create, pl_sck_vt_destroy};
use crate::vmic_ring::{MicWriter, PlVmicShmLayout};

const COREAUDIO_HAL_DRIVER_PATH: &str = "/Library/Audio/Plug-Ins/HAL/PrismLinkVirtualMic.driver";
const COREAUDIO_HAL_BIN_PATH: &str =
    "/Library/Audio/Plug-Ins/HAL/PrismLinkVirtualMic.driver/Contents/MacOS/PrismLinkVirtualMic";
const COREAUDIO_SHM_DIR: &str = "/Library/Application Support/PrismLink";
const COREAUDIO_SHM_PATH: &str = "/Library/Application Support/PrismLink/vmic.shm";

/// Probe without creating anything, or open the writer relative to the verified installer directory.
fn virtual_mic_file(create: bool) -> io::Result<Option<File>> {
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(COREAUDIO_SHM_DIR)?;
    let owner = unsafe { libc::geteuid() };
    let metadata = dir.metadata()?;
    if metadata.uid() != owner || metadata.mode() & 0o700 != 0o700 || metadata.mode() & 0o002 != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "check virtual mic directory owner and permissions",
        ));
    }
    let mut flags = libc::O_RDWR | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
    if create {
        flags |= libc::O_CREAT;
    }
    // SAFETY: dir stays open throughout openat, and the file name is a fixed C literal.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            c"vmic.shm".as_ptr(),
            flags,
            0o644 as libc::c_int,
        )
    };
    if fd < 0 {
        let err = io::Error::last_os_error();
        return if !create && err.kind() == io::ErrorKind::NotFound {
            Ok(None)
        } else {
            Err(err)
        };
    }
    // SAFETY: openat returned a new descriptor now owned by this File.
    let file = unsafe { File::from_raw_fd(fd) };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.uid() != owner {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "expected a single local virtual mic file owned by the host account",
        ));
    }
    if create {
        // Only one host can publish samples at a time. CoreAudio reads without locking.
        if unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        file.set_permissions(std::fs::Permissions::from_mode(0o644))?;
        file.set_len(COREAUDIO_SHM_TOTAL_BYTES as u64)?;
    }
    Ok(Some(file))
}

struct StopSignal {
    stopped: AtomicBool,
    lock: Mutex<()>,
    cv: Condvar,
}

impl StopSignal {
    fn new() -> Self {
        Self {
            stopped: AtomicBool::new(false),
            lock: Mutex::new(()),
            cv: Condvar::new(),
        }
    }

    fn signal(&self) {
        self.stopped.store(true, Ordering::Release);
        let _guard = self.lock.lock().unwrap();
        self.cv.notify_all();
    }

    fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    fn wait(&self) {
        let mut guard = self.lock.lock().unwrap();
        while !self.is_stopped() {
            guard = self.cv.wait(guard).unwrap();
        }
    }
}

struct MacAudioHandle {
    stop: Arc<StopSignal>,
    join: Option<JoinHandle<()>>,
}

impl MacAudioHandle {
    fn stop_inner(&mut self) {
        self.stop.signal();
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
        let stop = Arc::new(StopSignal::new());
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
                // Minimal 2x2 @ 1fps audio-only ScreenCaptureKit stream (no VT encoder or Annex-B
                // scratch buffer allocated) + Condvar stop wait (0 Hz thread wakeups).
                let raw = unsafe {
                    pl_sck_vt_create(
                        main_id,
                        2,
                        2,
                        1,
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
                stop_bg.wait();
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
        if !Path::new(COREAUDIO_HAL_BIN_PATH).is_file() {
            return Err(HostError::Audio(
                "CoreAudio virtual microphone driver is not installed".into(),
            ));
        }
        if config.channels != 1 || config.sample_rate_hz != 48_000 {
            return Err(HostError::Audio(
                "CoreAudio virtual microphone requires 48 kHz mono".into(),
            ));
        }
        let shm_file = virtual_mic_file(true)
            .map_err(HostError::Io)?
            .ok_or_else(|| HostError::Audio("CoreAudio virtual mic file unavailable".into()))?;
        let stop = Arc::new(StopSignal::new());
        let stop_bg = stop.clone();
        let (ready_tx, ready_rx) = crossbeam_channel::bounded(1);
        let join = thread::Builder::new()
            .name("prismlink-macos-vmic".into())
            .spawn(move || {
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
                    let _ = ready_tx.send(Err(io::Error::last_os_error()));
                    return;
                }
                // SAFETY: the mapping spans the checked C ABI layout. CoreAudio can read
                // concurrently, so use shared references and publish sample bits atomically.
                let layout = unsafe { &*ptr.cast::<PlVmicShmLayout>() };
                let mut writer = MicWriter::new(layout);
                let _ = ready_tx.send(Ok(()));
                info!(
                    shm = COREAUDIO_SHM_PATH,
                    rate = config.sample_rate_hz,
                    "macOS CoreAudio AudioServerPlugIn atomic mmap SHM writer active"
                );
                while !stop_bg.is_stopped() {
                    let pcm = match pcm_rx.recv_timeout(std::time::Duration::from_millis(20)) {
                        Ok(frame) => frame.samples,
                        Err(crossbeam_channel::RecvTimeoutError::Timeout) => Vec::new(),
                        Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                    };
                    writer.update(&pcm, std::time::Instant::now());
                }
                drop(writer);
                unsafe {
                    libc::munmap(ptr, COREAUDIO_SHM_TOTAL_BYTES);
                }
            })
            .map_err(HostError::Io)?;

        let handle = MacAudioHandle {
            stop,
            join: Some(join),
        };
        ready_rx
            .recv()
            .map_err(|_| HostError::Audio("CoreAudio virtual mic exited during startup".into()))?
            .map_err(HostError::Io)?;
        Ok(Box::new(handle))
    }

    fn check_virtual_mic_readiness(&self) -> VirtualMicStatus {
        if Path::new(COREAUDIO_HAL_BIN_PATH).is_file() {
            if let Err(error) = virtual_mic_file(false) {
                return VirtualMicStatus::PermissionRequired {
                    guidance: format!(
                        "Cannot access {COREAUDIO_SHM_PATH} ({error}). Run install-hal-plugin.sh from the account that runs PrismLink."
                    ),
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
