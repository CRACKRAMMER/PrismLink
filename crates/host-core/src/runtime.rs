use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, TrySendError};
use prismlink_media_common::{EncodedPacket, StreamVideoConfig};
use tracing::{debug, error, info, warn};

use crate::HostError;
use crate::traits::{PipelineStep, VideoPipelineFactory};

/// Bounded lock-free bridge capacity between the dedicated OS media thread and the network pacer.
/// Kept intentionally tiny (4 frames) so backpressure never adds queuing latency.
pub const MEDIA_BRIDGE_CAPACITY: usize = 4;

/// Control handle for a running dedicated OS video capture+encode thread.
pub struct MediaThreadHandle {
    stop_flag: Arc<AtomicBool>,
    force_idr_flag: Arc<AtomicBool>,
    pending_bitrate_kbps: Arc<AtomicU32>,
    pending_reconfigure: Arc<Mutex<Option<StreamVideoConfig>>>,
    join: Option<JoinHandle<Result<(), HostError>>>,
}

impl MediaThreadHandle {
    pub fn request_idr(&self) {
        self.force_idr_flag.store(true, Ordering::Release);
    }

    pub fn set_target_bitrate_kbps(&self, bitrate_kbps: u32) {
        self.pending_bitrate_kbps
            .store(bitrate_kbps, Ordering::Release);
    }

    pub fn reconfigure(&self, cfg: StreamVideoConfig) {
        *self.pending_reconfigure.lock().unwrap() = Some(cfg);
    }

    pub fn stop(mut self) -> Result<(), HostError> {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(handle) = self.join.take() {
            match handle.join() {
                Ok(res) => res,
                Err(_) => Err(HostError::Capture("media thread panicked".into())),
            }
        } else {
            Ok(())
        }
    }
}

/// Spawn the dedicated synchronous OS media thread.
///
/// The `VideoPipelineFactory` moves onto the new OS thread and constructs the thread-pinned (`!Send`)
/// platform `VideoPipeline` locally (DXGI / Vulkan-PipeWire / ScreenCaptureKit-VideoToolbox),
/// emitting platform-agnostic `EncodedPacket`s over a bounded channel (dropping stale non-IDR frames
/// under network congestion so latency never balloons).
pub fn spawn_video_media_thread(
    factory: Arc<dyn VideoPipelineFactory>,
    initial_config: StreamVideoConfig,
) -> Result<(MediaThreadHandle, Receiver<EncodedPacket>), HostError> {
    let (tx, rx) = crossbeam_channel::bounded::<EncodedPacket>(MEDIA_BRIDGE_CAPACITY);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let force_idr_flag = Arc::new(AtomicBool::new(true));
    let pending_bitrate_kbps = Arc::new(AtomicU32::new(0));
    let pending_reconfigure: Arc<Mutex<Option<StreamVideoConfig>>> = Arc::new(Mutex::new(None));

    let stop_clone = stop_flag.clone();
    let idr_clone = force_idr_flag.clone();
    let bitrate_clone = pending_bitrate_kbps.clone();
    let reconf_clone = pending_reconfigure.clone();
    let rx_evict = rx.clone();

    let join = thread::Builder::new()
        .name("prismlink-video-media".into())
        .spawn(move || -> Result<(), HostError> {
            let mut pipeline = match factory.create_pipeline(initial_config) {
                Ok(p) => p,
                Err(e) => {
                    error!(error = %e, "dedicated OS video media thread failed to create pipeline");
                    return Err(e);
                }
            };
            info!(
                backend = pipeline.backend_name(),
                "started dedicated OS video media thread"
            );

            let step_timeout = Duration::from_millis(16);
            while !stop_clone.load(Ordering::Acquire) {
                let maybe_reconf = reconf_clone.lock().unwrap().take();
                if let Some(new_cfg) = maybe_reconf {
                    if let Err(e) = pipeline.reconfigure(new_cfg) {
                        warn!(error = %e, "failed to reconfigure live video pipeline");
                    } else {
                        idr_clone.store(true, Ordering::Release);
                    }
                }
                let new_br = bitrate_clone.swap(0, Ordering::AcqRel);
                if new_br > 0
                    && let Err(e) = pipeline.update_bitrate(new_br)
                {
                    warn!(error = %e, bitrate_kbps = new_br, "failed to update encoder bitrate");
                }

                let force_idr = idr_clone.swap(false, Ordering::AcqRel);
                let step_result = match pipeline.step(step_timeout, force_idr) {
                    Ok(s) => s,
                    Err(e) => {
                        error!(error = %e, "dedicated OS video media thread fatal step error");
                        return Err(e);
                    }
                };
                match step_result {
                    PipelineStep::Encoded(pkt) => {
                        if push_latest_packet(&tx, &rx_evict, pkt) {
                            // An older encoded frame was evicted under backpressure: immediately
                            // force an IDR so we never transmit P-frames referencing an evicted frame!
                            idr_clone.store(true, Ordering::Release);
                        }
                    }
                    PipelineStep::Idle => {
                        // Preserve pending PLI/IDR request across static-screen idle timeouts!
                        if force_idr {
                            idr_clone.store(true, Ordering::Release);
                        }
                    }
                    PipelineStep::TopologyChanged(disp) => {
                        info!(
                            display_id = disp.display_id,
                            width = disp.width,
                            height = disp.height,
                            "display topology changed; scheduling IDR"
                        );
                        idr_clone.store(true, Ordering::Release);
                    }
                    PipelineStep::RecoverableReset => {
                        warn!("capture pipeline reported recoverable reset; requesting IDR");
                        idr_clone.store(true, Ordering::Release);
                    }
                }
            }

            debug!("dedicated OS video media thread exiting cleanly");
            Ok(())
        })?;

    Ok((
        MediaThreadHandle {
            stop_flag,
            force_idr_flag,
            pending_bitrate_kbps,
            pending_reconfigure,
            join: Some(join),
        },
        rx,
    ))
}

/// Non-blocking bounded enqueue: if the network consumer falls behind, evict the oldest queued packet
/// so the latest frame is delivered with minimum latency. Returns `true` if an older frame was evicted.
fn push_latest_packet(
    tx: &Sender<EncodedPacket>,
    rx_evict: &Receiver<EncodedPacket>,
    mut pkt: EncodedPacket,
) -> bool {
    let mut evicted = false;
    loop {
        match tx.try_send(pkt) {
            Ok(()) => return evicted,
            Err(TrySendError::Full(returned)) => {
                pkt = returned;
                if rx_evict.try_recv().is_ok() {
                    evicted = true;
                }
            }
            Err(TrySendError::Disconnected(_)) => return evicted,
        }
    }
}
