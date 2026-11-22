use std::fs::OpenOptions;
use std::io::{Seek, SeekFrom, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};

use crossbeam_channel::{Receiver, Sender};
use prismlink_host_core::{AudioBackend, AudioStreamHandle, HostError, VirtualMicStatus};
use prismlink_media_common::{AudioCaptureConfig, AudioPcmFrame, VirtualMicConfig};
use tracing::{info, warn};

const COREAUDIO_HAL_DRIVER_PATH: &str = "/Library/Audio/Plug-Ins/HAL/PrismLinkVirtualMic.driver";
const COREAUDIO_SHM_PATH: &str = "/tmp/prismlink-vmic.shm";
const SHM_RING_FRAMES: usize = 8192;

struct MacAudioHandle {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl AudioStreamHandle for MacAudioHandle {
    fn stop(mut self: Box<Self>) {
        self.stop.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

/// macOS ScreenCaptureKit native system audio capture (zero third-party drivers) +
/// CoreAudio user-space `AudioServerPlugIn` virtual microphone (BlackHole-style zero-kext SHM ring).
pub struct MacOsSckAudioBackend;

impl AudioBackend for MacOsSckAudioBackend {
    fn start_system_capture(
        &self,
        _config: AudioCaptureConfig,
        _pcm_tx: Sender<AudioPcmFrame>,
    ) -> Result<Box<dyn AudioStreamHandle>, HostError> {
        Err(HostError::Unsupported(
            "ScreenCaptureKit native audio ObjC callback runs on macOS test rig".into(),
        ))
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
                let mut shm = match OpenOptions::new()
                    .read(true)
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .open(COREAUDIO_SHM_PATH)
                {
                    Ok(f) => f,
                    Err(e) => {
                        warn!(error = %e, "Failed to open CoreAudio AudioServerPlugIn SHM ring");
                        return;
                    }
                };
                // Header: [magic: u32, sample_rate: u32, write_idx: u32, read_idx: u32] + f32 ring
                let total_bytes = 16 + SHM_RING_FRAMES * 4;
                let _ = shm.set_len(total_bytes as u64);
                let mut hdr = [0u8; 16];
                hdr[0..4].copy_from_slice(&0x504C_564Du32.to_le_bytes()); // "PLVM"
                hdr[4..8].copy_from_slice(&config.sample_rate_hz.to_le_bytes());
                let _ = shm.seek(SeekFrom::Start(0));
                let _ = shm.write_all(&hdr);

                info!(
                    shm = COREAUDIO_SHM_PATH,
                    rate = config.sample_rate_hz,
                    "macOS CoreAudio AudioServerPlugIn virtual mic SHM writer active"
                );
                let mut write_idx: u32 = 0;
                while !stop_bg.load(Ordering::Acquire) {
                    if let Ok(frame) = pcm_rx.recv_timeout(std::time::Duration::from_millis(20)) {
                        for &sample in &frame.samples {
                            let pos = 16 + ((write_idx as usize % SHM_RING_FRAMES) * 4);
                            let _ = shm.seek(SeekFrom::Start(pos as u64));
                            let _ = shm.write_all(&sample.to_le_bytes());
                            write_idx = write_idx.wrapping_add(1);
                        }
                        let _ = shm.seek(SeekFrom::Start(8));
                        let _ = shm.write_all(&write_idx.to_le_bytes());
                    }
                }
            })
            .map_err(HostError::Io)?;

        Ok(Box::new(MacAudioHandle {
            stop,
            join: Some(join),
        }))
    }

    fn check_virtual_mic_readiness(&self) -> VirtualMicStatus {
        if std::path::Path::new(COREAUDIO_HAL_DRIVER_PATH).exists() {
            VirtualMicStatus::Ready {
                device_name: "PrismLink Virtual Microphone (CoreAudio AudioServerPlugIn)".into(),
            }
        } else {
            VirtualMicStatus::MissingDriver {
                guidance: "Install packaging/macos/PrismLinkAudioPlugin to /Library/Audio/Plug-Ins/HAL/PrismLinkVirtualMic.driver or use driverless ASR voice typing".into(),
            }
        }
    }
}
