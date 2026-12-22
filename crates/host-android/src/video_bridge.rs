//! Zero-copy Binder `Surface` -> NDK `AMediaCodec` Annex-B packet bridge implementing `host-core`'s
//! `VideoPipeline` and `VideoPipelineFactory`.
//!
//! Architecture:
//! - Main App creates `AMediaCodec` (`KEY_LOW_LATENCY=1`) and obtains its input `Surface`.
//! - Main App passes that `Surface` zero-copy over Binder IPC to `privileged-daemon`.
//! - `privileged-daemon` attaches `VirtualDisplay` directly to that `Surface` (SurfaceFlinger GPU -> encoder).
//! - Main App drains encoded H.264/HEVC Annex-B access units and submits them here with zero pixel copies.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use bytes::Bytes;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TrySendError};
use prismlink_host_core::{HostError, PipelineStep, VideoPipeline, VideoPipelineFactory};
use prismlink_media_common::{
    DisplayInfo, EncodedPacket, EncoderCapability, StreamVideoConfig, VideoCodec,
};

pub const ANDROID_VIDEO_QUEUE_CAP: usize = 8;

/// Control callback invoked when `host-core` requests an IDR keyframe, reconfiguration,
/// or dynamic bitrate change on the Android `AMediaCodec` hardware encoder.
pub trait AndroidEncoderControl: Send + Sync {
    fn start_encoder(&self, _config: &StreamVideoConfig) {}
    fn request_sync_frame(&self);
    fn set_bitrate_kbps(&self, bitrate_kbps: u32);
    fn reconfigure_encoder(&self, _config: &StreamVideoConfig) {}
    fn stop_encoder(&self);
}

pub struct NoopAndroidEncoderControl;

impl AndroidEncoderControl for NoopAndroidEncoderControl {
    fn request_sync_frame(&self) {}
    fn set_bitrate_kbps(&self, _bitrate_kbps: u32) {}
    fn stop_encoder(&self) {}
}

/// Shared lifecycle state serializing `create_pipeline()`, `Drop`, and `fail_active_capture()`
/// so a stale pipeline `Drop` can NEVER stop a newly created pipeline's hardware encoder.
struct ActiveEncoderState {
    active_gen: u64,
    latest_ingress: Option<AndroidEncodedVideoIngress>,
}

/// Producer handle held by Android Kotlin/NDK `AMediaCodec` output drain thread.
#[derive(Clone)]
pub struct AndroidEncodedVideoIngress {
    tx: Sender<EncodedPacket>,
    rx_evict: Receiver<EncodedPacket>,
    closed: Arc<AtomicBool>,
    fatal_error: Arc<Mutex<Option<String>>>,
    idr_requested: Arc<AtomicBool>,
    target_bitrate_kbps: Arc<AtomicU32>,
}

impl AndroidEncodedVideoIngress {
    /// Push a freshly hardware-encoded Annex-B packet; returns `false` if congested or closed.
    /// Keyframes (`is_idr`) and codec config (`has_codec_config`) evict one stale queued frame
    /// when congested so recovery frames are never silently dropped.
    #[allow(clippy::too_many_arguments)]
    pub fn push_annex_b_packet(
        &self,
        stream_id: u8,
        frame_id: u32,
        capture_ts_us: u64,
        is_idr: bool,
        has_codec_config: bool,
        codec: VideoCodec,
        payload: Vec<u8>,
    ) -> bool {
        if self.closed.load(Ordering::Acquire) {
            return false;
        }
        let pkt = EncodedPacket {
            stream_id,
            frame_id,
            capture_ts_us,
            capture_duration_us: 0,
            convert_duration_us: 0,
            encode_duration_us: 0,
            is_software_encoder: false,
            codec,
            is_idr,
            has_codec_config,
            payload: Bytes::from(payload),
        };
        match self.tx.try_send(pkt) {
            Ok(()) => true,
            Err(TrySendError::Full(pkt)) if is_idr || has_codec_config => {
                let _ = self.rx_evict.try_recv();
                self.tx.try_send(pkt).is_ok()
            }
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => false,
        }
    }

    /// Record a fatal Android `MediaCodec` or `VirtualDisplay` error so `step()` exits immediately
    /// instead of hanging in `PipelineStep::Idle`.
    pub fn mark_failed(&self, reason: String) {
        *self.fatal_error.lock().unwrap() = Some(reason);
        self.closed.store(true, Ordering::Release);
    }

    pub fn take_idr_requested(&self) -> bool {
        self.idr_requested.swap(false, Ordering::AcqRel)
    }

    pub fn target_bitrate_kbps(&self) -> u32 {
        self.target_bitrate_kbps.load(Ordering::Acquire)
    }
}

pub struct AndroidSurfaceVideoPipeline {
    rx: Receiver<EncodedPacket>,
    closed: Arc<AtomicBool>,
    fatal_error: Arc<Mutex<Option<String>>>,
    idr_requested: Arc<AtomicBool>,
    target_bitrate_kbps: Arc<AtomicU32>,
    displays: Arc<RwLock<Vec<DisplayInfo>>>,
    control: Arc<dyn AndroidEncoderControl>,
    active_config: Mutex<StreamVideoConfig>,
    pipeline_gen: u64,
    lifecycle: Arc<Mutex<ActiveEncoderState>>,
}

impl AndroidSurfaceVideoPipeline {
    pub fn new_pair(
        initial_config: StreamVideoConfig,
        displays: Vec<DisplayInfo>,
        control: Arc<dyn AndroidEncoderControl>,
    ) -> (Self, AndroidEncodedVideoIngress) {
        let lifecycle = Arc::new(Mutex::new(ActiveEncoderState {
            active_gen: 1,
            latest_ingress: None,
        }));
        let displays = Arc::new(RwLock::new(displays));
        let (pipeline, ingress) = Self::new_pair_with_lifecycle(
            initial_config,
            displays,
            control,
            1,
            Arc::clone(&lifecycle),
        );
        lifecycle.lock().unwrap().latest_ingress = Some(ingress.clone());
        (pipeline, ingress)
    }

    fn new_pair_with_lifecycle(
        initial_config: StreamVideoConfig,
        displays: Arc<RwLock<Vec<DisplayInfo>>>,
        control: Arc<dyn AndroidEncoderControl>,
        pipeline_gen: u64,
        lifecycle: Arc<Mutex<ActiveEncoderState>>,
    ) -> (Self, AndroidEncodedVideoIngress) {
        let (tx, rx) = crossbeam_channel::bounded(ANDROID_VIDEO_QUEUE_CAP);
        let closed = Arc::new(AtomicBool::new(false));
        let fatal_error = Arc::new(Mutex::new(None));
        let idr_requested = Arc::new(AtomicBool::new(false));
        let target_bitrate_kbps = Arc::new(AtomicU32::new(initial_config.target_bitrate_kbps));
        let ingress = AndroidEncodedVideoIngress {
            tx,
            rx_evict: rx.clone(),
            closed: Arc::clone(&closed),
            fatal_error: Arc::clone(&fatal_error),
            idr_requested: Arc::clone(&idr_requested),
            target_bitrate_kbps: Arc::clone(&target_bitrate_kbps),
        };
        let pipeline = Self {
            rx,
            closed,
            fatal_error,
            idr_requested,
            target_bitrate_kbps,
            displays,
            control,
            active_config: Mutex::new(initial_config),
            pipeline_gen,
            lifecycle,
        };
        (pipeline, ingress)
    }

    pub fn active_config(&self) -> StreamVideoConfig {
        self.active_config.lock().unwrap().clone()
    }
}

impl VideoPipeline for AndroidSurfaceVideoPipeline {
    fn backend_name(&self) -> &'static str {
        "Android AMediaCodec Surface"
    }

    fn list_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        Ok(self.displays.read().unwrap().clone())
    }

    fn reconfigure(&mut self, config: StreamVideoConfig) -> Result<(), HostError> {
        self.target_bitrate_kbps
            .store(config.target_bitrate_kbps, Ordering::Release);
        self.control.reconfigure_encoder(&config);
        self.control.set_bitrate_kbps(config.target_bitrate_kbps);
        self.idr_requested.store(true, Ordering::Release);
        self.control.request_sync_frame();
        *self.active_config.lock().unwrap() = config;
        Ok(())
    }

    fn step(&mut self, timeout: Duration, force_idr: bool) -> Result<PipelineStep, HostError> {
        if let Some(reason) = self.fatal_error.lock().unwrap().clone() {
            return Err(HostError::Encoder(reason));
        }
        if force_idr {
            self.idr_requested.store(true, Ordering::Release);
            self.control.request_sync_frame();
        }
        match self.rx.recv_timeout(timeout) {
            Ok(pkt) => Ok(PipelineStep::Encoded(pkt)),
            Err(RecvTimeoutError::Timeout) => {
                if let Some(reason) = self.fatal_error.lock().unwrap().clone() {
                    return Err(HostError::Encoder(reason));
                }
                Ok(PipelineStep::Idle)
            }
            Err(RecvTimeoutError::Disconnected) => {
                let reason = self
                    .fatal_error
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or_else(|| "Android AMediaCodec ingress closed".into());
                Err(HostError::Encoder(reason))
            }
        }
    }

    fn update_bitrate(&mut self, bitrate_kbps: u32) -> Result<(), HostError> {
        self.target_bitrate_kbps
            .store(bitrate_kbps, Ordering::Release);
        self.control.set_bitrate_kbps(bitrate_kbps);
        Ok(())
    }
}

impl Drop for AndroidSurfaceVideoPipeline {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        // Serialize generation check + stop_encoder under the shared lifecycle mutex so a stale
        // pipeline drop can NEVER race with and kill a freshly created pipeline.
        let mut state = self.lifecycle.lock().unwrap();
        if state.active_gen == self.pipeline_gen {
            state.latest_ingress = None;
            self.control.stop_encoder();
        }
    }
}

/// Factory returning `AndroidSurfaceVideoPipeline` backed by hardware `AMediaCodec` capabilities.
pub struct AndroidHostVideoFactory {
    displays: Arc<RwLock<Vec<DisplayInfo>>>,
    control: Arc<dyn AndroidEncoderControl>,
    lifecycle: Arc<Mutex<ActiveEncoderState>>,
}

impl AndroidHostVideoFactory {
    pub fn new(displays: Vec<DisplayInfo>, control: Arc<dyn AndroidEncoderControl>) -> Self {
        Self {
            displays: Arc::new(RwLock::new(displays)),
            control,
            lifecycle: Arc::new(Mutex::new(ActiveEncoderState {
                active_gen: 0,
                latest_ingress: None,
            })),
        }
    }

    pub fn latest_ingress(&self) -> Option<AndroidEncodedVideoIngress> {
        self.lifecycle.lock().unwrap().latest_ingress.clone()
    }

    /// Update advertised Android display geometry (e.g. after portrait/landscape rotation).
    pub fn update_displays(&self, displays: Vec<DisplayInfo>) {
        if !displays.is_empty() {
            *self.displays.write().unwrap() = displays;
        }
    }

    /// Fail the currently active capture ingress so `host-core` exits its wait loop cleanly
    /// if `MediaCodec` or `VirtualDisplay` initialization/encoding fails.
    pub fn fail_active_capture(&self, reason: String) {
        let mut state = self.lifecycle.lock().unwrap();
        if let Some(ingress) = state.latest_ingress.take() {
            ingress.mark_failed(reason);
        }
    }
}

impl VideoPipelineFactory for AndroidHostVideoFactory {
    fn create_pipeline(
        &self,
        initial: StreamVideoConfig,
    ) -> Result<Box<dyn VideoPipeline>, HostError> {
        let mut state = self.lifecycle.lock().unwrap();
        state.active_gen = state.active_gen.wrapping_add(1);
        let generation = state.active_gen;
        let (pipeline, ingress) = AndroidSurfaceVideoPipeline::new_pair_with_lifecycle(
            initial.clone(),
            Arc::clone(&self.displays),
            Arc::clone(&self.control),
            generation,
            Arc::clone(&self.lifecycle),
        );
        state.latest_ingress = Some(ingress);
        self.control.start_encoder(&initial);
        Ok(Box::new(pipeline))
    }

    fn probe_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        Ok(self.displays.read().unwrap().clone())
    }

    fn probe_encoder_capabilities(&self) -> Vec<EncoderCapability> {
        vec![
            EncoderCapability {
                codec: VideoCodec::Hevc,
                max_width: 3840,
                max_height: 3840,
                max_fps: 120,
                supports_yuv444: false,
                supports_sw_yuv444: false,
                supports_hdr10: false,
                hardware_accelerated: true,
                backend_label: "Android AMediaCodec Surface (HEVC)".into(),
            },
            EncoderCapability {
                codec: VideoCodec::H264,
                max_width: 3840,
                max_height: 3840,
                max_fps: 120,
                supports_yuv444: false,
                supports_sw_yuv444: false,
                supports_hdr10: false,
                hardware_accelerated: true,
                backend_label: "Android AMediaCodec Surface (H.264)".into(),
            },
        ]
    }
}
