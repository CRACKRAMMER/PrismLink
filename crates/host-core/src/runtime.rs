use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, TrySendError};
use prismlink_media_common::{EncodedPacket, StreamVideoConfig};
use tracing::{debug, error, info, warn};

use crate::HostError;
use crate::traits::{PipelineStep, VideoPipelineFactory};

/// Bounded lock-free bridge capacity between the dedicated OS media thread and the OS UDP pacer.
/// Kept at 2 frames (single-stage, no second Tokio queue) to eliminate double-queue bufferbloat.
pub const MEDIA_BRIDGE_CAPACITY: usize = 2;
/// Minimum interval between PLI / eviction-triggered IDRs to prevent self-sustaining IDR storms.
const IDR_COOLDOWN: Duration = Duration::from_millis(200);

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

    pub fn idr_flag(&self) -> Arc<AtomicBool> {
        self.force_idr_flag.clone()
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

impl Drop for MediaThreadHandle {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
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
    spawn_video_media_thread_for_stream(factory, initial_config, 0)
}

/// Spawn a dedicated synchronous OS media thread tagged with `stream_id` (`0` = primary display,
/// `1..=3` = concurrent secondary display streams multiplexed over the same UDP session).
pub fn spawn_video_media_thread_for_stream(
    factory: Arc<dyn VideoPipelineFactory>,
    initial_config: StreamVideoConfig,
    stream_id: u8,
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
        .name(format!("prismlink-video-media-{stream_id}"))
        .spawn(move || -> Result<(), HostError> {
            let mut active_cfg = initial_config.clone();
            let mut active_fps = active_cfg.fps.clamp(15, 360);
            let mut active_cfr = active_cfg.constant_fps;
            let mut pipeline = match factory
                .create_pipeline_for_display(active_cfg.display_id, active_cfg.clone())
            {
                Ok(p) => p,
                Err(e) => {
                    error!(stream_id, error = %e, "dedicated OS video media thread failed to create pipeline");
                    return Err(e);
                }
            };
            info!(
                stream_id,
                backend = pipeline.backend_name(),
                fps = active_fps,
                constant_fps = active_cfr,
                "started dedicated OS video media thread"
            );

            let compute_step_timeout = |fps: u32, cfr: bool| -> Duration {
                if cfr {
                    let us = (1_000_000u64 / u64::from(fps.clamp(15, 360))).clamp(2_000, 67_000);
                    Duration::from_micros(us)
                } else {
                    Duration::from_millis(16)
                }
            };
            let mut step_timeout = compute_step_timeout(active_fps, active_cfr);
            let mut last_idr_emitted: Option<Instant> = None;
            let mut last_pli_idr_emitted: Option<Instant> = None;
            let mut eviction_idr_pending = false;
            let mut urgent_idr = true; // First frame & topology/reconfig bypass cooldown
            let mut reset_backoff_ms: u64 = 50;
            while !stop_clone.load(Ordering::Acquire) {
                let maybe_reconf = reconf_clone.lock().unwrap().take();
                if let Some(new_cfg) = maybe_reconf {
                    let next_fps = new_cfg.fps.clamp(15, 360);
                    let next_cfr = new_cfg.constant_fps;
                    if let Err(e) = pipeline.reconfigure(new_cfg.clone()) {
                        warn!(error = %e, "failed to reconfigure live video pipeline");
                    } else {
                        active_cfg = new_cfg;
                        active_fps = next_fps;
                        active_cfr = next_cfr;
                        step_timeout = compute_step_timeout(active_fps, active_cfr);
                        idr_clone.store(true, Ordering::Release);
                        urgent_idr = true;
                        reset_backoff_ms = 50;
                    }
                }
                let new_br = bitrate_clone.swap(0, Ordering::AcqRel);
                if new_br > 0 {
                    active_cfg.target_bitrate_kbps = new_br;
                    if let Err(e) = pipeline.update_bitrate(new_br) {
                        warn!(error = %e, bitrate_kbps = new_br, "failed to update encoder bitrate");
                    }
                }

                let explicit_idr_pending = idr_clone.load(Ordering::Acquire);
                let pli_cooldown_ok =
                    last_pli_idr_emitted.is_none_or(|t| t.elapsed() >= IDR_COOLDOWN);
                let eviction_cooldown_ok =
                    last_idr_emitted.is_none_or(|t| t.elapsed() >= IDR_COOLDOWN);
                let mut triggered_by_pli = false;
                let force_idr = if urgent_idr {
                    idr_clone.store(false, Ordering::Release);
                    eviction_idr_pending = false;
                    urgent_idr = false;
                    true
                } else if explicit_idr_pending && pli_cooldown_ok {
                    idr_clone.store(false, Ordering::Release);
                    eviction_idr_pending = false;
                    triggered_by_pli = true;
                    true
                } else if eviction_idr_pending && eviction_cooldown_ok {
                    eviction_idr_pending = false;
                    true
                } else {
                    false
                };
                let step_result = match pipeline.step(step_timeout, force_idr) {
                    Ok(s) => s,
                    Err(e) => {
                        error!(error = %e, "dedicated OS video media thread fatal step error");
                        return Err(e);
                    }
                };
                if force_idr && matches!(step_result, PipelineStep::Idle) {
                    // Restore pending IDR flag if the pipeline returned Idle (e.g. VFR static-frame
                    // rate-limit gap) so the next tick still emits the requested keyframe.
                    idr_clone.store(true, Ordering::Release);
                }
                match step_result {
                    PipelineStep::Encoded(mut pkt) => {
                        reset_backoff_ms = 50;
                        pkt.stream_id = stream_id;
                        if pkt.is_idr {
                            let now = Instant::now();
                            last_idr_emitted = Some(now);
                            if triggered_by_pli {
                                last_pli_idr_emitted = Some(now);
                            }
                        }
                        if push_latest_packet(&tx, &rx_evict, pkt) {
                            // An older encoded frame was evicted under backpressure: schedule an IDR
                            // subject to IDR_COOLDOWN so we never spiral into an IDR storm.
                            eviction_idr_pending = true;
                        }
                    }
                    PipelineStep::Idle => {
                        // Preserve pending PLI/IDR request across static-screen idle timeouts!
                        if force_idr {
                            idr_clone.store(true, Ordering::Release);
                            urgent_idr = true;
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
                        urgent_idr = true;
                    }
                    PipelineStep::RecoverableReset => {
                        warn!(
                            stream_id,
                            backoff_ms = reset_backoff_ms,
                            "capture pipeline reported recoverable reset; rebuilding pipeline and requesting IDR"
                        );
                        // Sleep in short interruptible slices so stop/shutdown stays responsive
                        // while preventing a 100% CPU tight-loop across DXGI_ERROR_ACCESS_LOST
                        // (UAC / lock screen / display switch) or disconnected capture channels.
                        let mut remaining_ms = reset_backoff_ms;
                        while remaining_ms > 0 && !stop_clone.load(Ordering::Acquire) {
                            let slice_ms = remaining_ms.min(25);
                            thread::sleep(Duration::from_millis(slice_ms));
                            remaining_ms -= slice_ms;
                        }
                        if stop_clone.load(Ordering::Acquire) {
                            break;
                        }
                        match factory
                            .create_pipeline_for_display(active_cfg.display_id, active_cfg.clone())
                        {
                            Ok(new_pipeline) => {
                                pipeline = new_pipeline;
                                reset_backoff_ms = 50;
                                info!(
                                    stream_id,
                                    backend = pipeline.backend_name(),
                                    "rebuilt video capture pipeline after recoverable reset"
                                );
                            }
                            Err(e) => {
                                warn!(
                                    stream_id,
                                    error = %e,
                                    next_backoff_ms = (reset_backoff_ms * 2).min(500),
                                    "pipeline rebuild after recoverable reset failed; will retry"
                                );
                                reset_backoff_ms = (reset_backoff_ms * 2).min(500);
                            }
                        }
                        idr_clone.store(true, Ordering::Release);
                        urgent_idr = true;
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
