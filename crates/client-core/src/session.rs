use std::time::{Duration, Instant};

use prismlink_media_common::{ClipboardSyncEngine, HighFreqInputRecord, ScenePreset};
use prismlink_net::LinkWarning;
use prismlink_protocol::{
    DiscreteInputSender, LinkProfile, ProtocolError, ReassembledVideoFrame, VideoFecShard,
    VideoFrameFecDecoder,
};

/// Client connection lifecycle state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientSessionState {
    Disconnected,
    ProbingPaths,
    HandshakingTls13,
    AwaitingPairingPin {
        host_fingerprint: String,
    },
    Streaming {
        session_id: u64,
        profile: LinkProfile,
        preset: ScenePreset,
        warning: Option<LinkWarning>,
    },
    Reconnecting,
}

/// Adaptive relative-mouse coalescer governed by `LinkProfile::mouse_coalesce_us`:
/// - LAN Direct: 0.75 ms (zero perceived latency for 1000–4000Hz gaming mice)
/// - Tailscale P2P: 1.75 ms (prevents saturating `wireguard-go` TUN queue)
/// - Tailscale DERP: 4.0 ms (keeps control responsive under relay congestion)
#[derive(Debug, Clone)]
pub struct MouseCoalescer {
    coalesce_interval: Duration,
    acc_dx: i32,
    acc_dy: i32,
    last_flush: Option<Instant>,
}

impl MouseCoalescer {
    pub fn from_profile(profile: &LinkProfile) -> Self {
        Self {
            coalesce_interval: Duration::from_micros(u64::from(profile.mouse_coalesce_us)),
            acc_dx: 0,
            acc_dy: 0,
            last_flush: None,
        }
    }

    pub fn update_profile(&mut self, profile: &LinkProfile) {
        self.coalesce_interval = Duration::from_micros(u64::from(profile.mouse_coalesce_us));
    }

    pub fn coalesce_interval(&self) -> Duration {
        self.coalesce_interval
    }

    pub fn has_pending(&self) -> bool {
        self.acc_dx != 0 || self.acc_dy != 0
    }

    /// Accumulate a raw relative mouse movement; emits a coalesced `HighFreqInputRecord`
    /// once the active `LinkProfile` coalescing interval has elapsed.
    pub fn push(&mut self, now: Instant, dx: i16, dy: i16) -> Option<HighFreqInputRecord> {
        self.acc_dx = self.acc_dx.saturating_add(i32::from(dx));
        self.acc_dy = self.acc_dy.saturating_add(i32::from(dy));

        let should_flush = match self.last_flush {
            None => true,
            Some(prev) => now.saturating_duration_since(prev) >= self.coalesce_interval,
        };

        if should_flush && (self.acc_dx != 0 || self.acc_dy != 0) {
            self.last_flush = Some(now);
            let out_dx = self.acc_dx.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
            let out_dy = self.acc_dy.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
            self.acc_dx -= i32::from(out_dx);
            self.acc_dy -= i32::from(out_dy);
            Some(HighFreqInputRecord::RelativeMouse {
                dx: out_dx,
                dy: out_dy,
            })
        } else {
            None
        }
    }

    /// Force flush any remaining accumulated delta (e.g., immediately before a mouse button click).
    pub fn flush_now(&mut self, now: Instant) -> Option<HighFreqInputRecord> {
        if self.acc_dx == 0 && self.acc_dy == 0 {
            return None;
        }
        self.last_flush = Some(now);
        let out_dx = self.acc_dx.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        let out_dy = self.acc_dy.clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16;
        self.acc_dx -= i32::from(out_dx);
        self.acc_dy -= i32::from(out_dy);
        Some(HighFreqInputRecord::RelativeMouse {
            dx: out_dx,
            dy: out_dy,
        })
    }
}

/// Video receive pipeline: feeds verified UDP shards into chunked RS-FEC reassembler and detects
/// unrecovered frame gaps to trigger immediate PLI/IDR (never retransmits expired frames).
pub struct VideoReceiveEngine {
    fec_decoder: VideoFrameFecDecoder,
    last_delivered_frame_id: Option<u32>,
    total_fec_recovered_shards: u64,
    unrecovered_frame_gaps: u64,
}

#[derive(Debug)]
pub struct VideoIngestOutcome {
    pub frame: Option<ReassembledVideoFrame>,
    /// True when a frame discontinuity was detected and the client should immediately send `RequestIdr`.
    pub request_idr: bool,
}

impl VideoReceiveEngine {
    pub fn new() -> Self {
        Self {
            fec_decoder: VideoFrameFecDecoder::new(4),
            last_delivered_frame_id: None,
            total_fec_recovered_shards: 0,
            unrecovered_frame_gaps: 0,
        }
    }

    pub fn total_fec_recovered_shards(&self) -> u64 {
        self.total_fec_recovered_shards
    }

    pub fn unrecovered_frame_gaps(&self) -> u64 {
        self.unrecovered_frame_gaps
    }

    pub fn take_dropped_incomplete_frames(&mut self) -> u32 {
        self.fec_decoder
            .take_dropped_incomplete_frames()
            .min(u64::from(u32::MAX)) as u32
    }

    pub fn ingest_verified_shard(
        &mut self,
        shard: VideoFecShard,
    ) -> Result<VideoIngestOutcome, ProtocolError> {
        let opt = self.fec_decoder.ingest_verified_shard(shard)?;
        Ok(self.finish_ingest(opt))
    }

    pub fn ingest_verified_parts(
        &mut self,
        header: prismlink_protocol::VideoInnerHeader,
        payload: &[u8],
    ) -> Result<VideoIngestOutcome, ProtocolError> {
        let opt = self.fec_decoder.ingest_verified_parts(header, payload)?;
        Ok(self.finish_ingest(opt))
    }

    fn finish_ingest(&mut self, opt: Option<ReassembledVideoFrame>) -> VideoIngestOutcome {
        let Some(frame) = opt else {
            return VideoIngestOutcome {
                frame: None,
                request_idr: false,
            };
        };

        self.total_fec_recovered_shards += frame.fec_recovered_shards as u64;
        let mut request_idr = false;
        if let Some(prev) = self.last_delivered_frame_id
            && frame.frame_id > prev + 1
            && !frame.is_idr
        {
            self.unrecovered_frame_gaps += u64::from(frame.frame_id - prev - 1);
            request_idr = true;
        }
        self.last_delivered_frame_id = Some(frame.frame_id);

        VideoIngestOutcome {
            frame: Some(frame),
            request_idr,
        }
    }
}

impl Default for VideoReceiveEngine {
    fn default() -> Self {
        Self::new()
    }
}

/// Voice uplink & AEC3 echo-cancellation hook (Phase 3 implementation boundary).
///
/// Full-duplex voice MUST pass downlink system audio as the far-end reference stream into
/// WebRTC AEC3 before encoding Opus 10ms/20ms uplink packets.
pub trait VoiceAecPipeline: Send + Sync {
    fn feed_far_end_reference_pcm(&mut self, stereo_48k_f32: &[f32]);
    fn process_near_end_mic_pcm(&mut self, mono_48k_f32: &[f32]) -> Vec<f32>;
}

/// Core platform-agnostic client runtime state shared by `client-desktop` and Android UniFFI.
pub struct ClientCore {
    pub state: ClientSessionState,
    pub video_rx: VideoReceiveEngine,
    pub discrete_input_tx: DiscreteInputSender,
    pub mouse_coalescer: MouseCoalescer,
    pub clipboard: ClipboardSyncEngine,
}

impl ClientCore {
    pub fn new(initial_profile: &LinkProfile) -> Self {
        Self {
            state: ClientSessionState::Disconnected,
            video_rx: VideoReceiveEngine::new(),
            discrete_input_tx: DiscreteInputSender::new(),
            mouse_coalescer: MouseCoalescer::from_profile(initial_profile),
            clipboard: ClipboardSyncEngine::new(),
        }
    }

    pub fn update_link_profile(&mut self, profile: &LinkProfile) {
        self.mouse_coalescer.update_profile(profile);
    }
}
