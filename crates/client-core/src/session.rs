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

    /// Discard any un-flushed relative deltas (called when transitioning to absolute Office mode).
    pub fn clear(&mut self) {
        self.acc_dx = 0;
        self.acc_dy = 0;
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

    /// A full decoder queue dropped a reference frame. Keep the FEC window
    /// and metrics, but require a new decodable starting point.
    pub(crate) fn wait_for_keyframe(&mut self) {
        self.last_delivered_frame_id = None;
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
        let before_dropped = self.fec_decoder.dropped_incomplete_frames();
        let opt = self.fec_decoder.ingest_verified_shard(shard)?;
        let evicted = self.fec_decoder.dropped_incomplete_frames() > before_dropped;
        Ok(self.finish_ingest(opt, evicted))
    }

    pub fn ingest_verified_parts(
        &mut self,
        header: prismlink_protocol::VideoInnerHeader,
        payload: &[u8],
    ) -> Result<VideoIngestOutcome, ProtocolError> {
        let before_dropped = self.fec_decoder.dropped_incomplete_frames();
        let opt = self.fec_decoder.ingest_verified_parts(header, payload)?;
        let evicted = self.fec_decoder.dropped_incomplete_frames() > before_dropped;
        Ok(self.finish_ingest(opt, evicted))
    }

    fn finish_ingest(
        &mut self,
        opt: Option<ReassembledVideoFrame>,
        evicted_incomplete: bool,
    ) -> VideoIngestOutcome {
        let Some(frame) = opt else {
            // Even when no frame completed on this shard, evicting an unrecoverable incomplete
            // frame from `active_frames` means the client has a missing reference frame and must
            // request an immediate PLI IDR rather than freezing until the next 5s GOP!
            if evicted_incomplete {
                self.unrecovered_frame_gaps = self.unrecovered_frame_gaps.saturating_add(1);
            }
            return VideoIngestOutcome {
                frame: None,
                request_idr: evicted_incomplete,
            };
        };

        self.total_fec_recovered_shards += frame.fec_recovered_shards as u64;
        let mut request_idr = evicted_incomplete && !frame.is_idr;
        if self.last_delivered_frame_id.is_none() && !frame.is_idr {
            // Frame 1 (initial IDR) never arrived before this orphaned P-frame: immediately ask
            // Host for a keyframe instead of locking last_delivered_frame_id onto an undecodable P-frame.
            self.unrecovered_frame_gaps = self.unrecovered_frame_gaps.saturating_add(1);
            return VideoIngestOutcome {
                frame: None,
                request_idr: true,
            };
        } else if let Some(prev) = self.last_delivered_frame_id
            && frame.frame_id > prev.saturating_add(1)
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

#[cfg(test)]
mod tests {
    use super::*;
    use prismlink_protocol::{LinkProfile, VideoFrameFecEncoder};

    #[test]
    fn fec_incomplete_frame_eviction_requests_idr_even_without_completed_frame() {
        let profile = LinkProfile::lan_direct();
        let mut rx = VideoReceiveEngine::new();
        // Feed only 1 shard of 5 consecutive multi-shard frames (> max_active_frames = 4) so none
        // complete; when frame 5 evicts incomplete frame 1, `request_idr` MUST become true!
        let payload = vec![0xAAu8; 4096];
        let mut triggered_pli = false;
        for frame_id in 1..=5u32 {
            let shards = VideoFrameFecEncoder::encode_frame(
                frame_id,
                u64::from(frame_id) * 8333,
                0,
                frame_id == 1,
                false,
                &payload,
                &profile,
                100,
            )
            .unwrap();
            assert!(shards.len() >= 3);
            let outcome = rx.ingest_verified_shard(shards[0].clone()).unwrap();
            assert!(outcome.frame.is_none());
            if outcome.request_idr {
                triggered_pli = true;
            }
        }
        assert!(
            triggered_pli,
            "evicting an incomplete FEC frame must trigger immediate PLI/RequestIdr"
        );
        assert!(rx.unrecovered_frame_gaps() >= 1);
    }

    #[test]
    fn queue_loss_waits_for_a_recovery_keyframe_then_resumes() {
        let mut rx = VideoReceiveEngine::new();
        for (id, is_idr, expected) in [
            (1, true, true),
            (2, false, true),
            (3, false, false),
            (4, false, false),
            (5, true, true),
            (6, false, true),
        ] {
            if id == 3 {
                rx.wait_for_keyframe();
            }
            let mut delivered = false;
            let mut requested = false;
            for shard in VideoFrameFecEncoder::encode_frame(
                id,
                u64::from(id),
                0,
                is_idr,
                is_idr,
                b"video",
                &LinkProfile::lan_direct(),
                50,
            )
            .unwrap()
            {
                let out = rx.ingest_verified_shard(shard).unwrap();
                delivered |= out.frame.is_some();
                requested |= out.request_idr;
            }
            assert_eq!(delivered, expected);
            assert_eq!(requested, !expected);
        }
    }

    #[test]
    fn video_receive_engine_requests_immediate_idr_when_orphan_p_frame_arrives_first() {
        let profile = LinkProfile::lan_direct();
        let mut rx = VideoReceiveEngine::new();
        let payload = vec![0x55u8; 512];
        // Simulate missing Frame 1 (IDR) and receiving Frame 2 (P-frame) first.
        let shards = VideoFrameFecEncoder::encode_frame(
            2, 16_666, 0, false, // NOT an IDR!
            false, &payload, &profile, 50,
        )
        .unwrap();
        let mut saw_pli = false;
        for sh in shards {
            let outcome = rx.ingest_verified_shard(sh).unwrap();
            assert!(
                outcome.frame.is_none(),
                "orphaned frame must not reach the decoder"
            );
            if outcome.request_idr {
                saw_pli = true;
            }
        }
        assert!(
            saw_pli,
            "receiving a non-IDR frame before any IDR must immediately request PLI/IDR"
        );
    }
}
