use std::time::{Duration, Instant};

use prismlink_protocol::LinkProfileKind;
use serde::{Deserialize, Serialize};

/// Source of the active network RTT readout shown in the HUD.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum RttSource {
    #[default]
    Unknown,
    UdpDataPath,
    TcpFallback,
}

/// Real-time 5-stage end-to-end latency breakdown rendered by the Prism HUD.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LatencyWaterfall {
    pub capture_ms: f32,
    pub convert_ms: f32,
    pub encode_ms: f32,
    pub network_rtt_ms: f32,
    pub decode_ms: f32,
    pub render_ms: f32,
    pub audio_buffer_ms: f32,
    pub is_software_encoder: bool,
}

impl LatencyWaterfall {
    pub fn estimated_e2e_ms(&self) -> f32 {
        self.capture_ms
            + self.convert_ms
            + self.encode_ms
            + (self.network_rtt_ms * 0.5)
            + self.decode_ms
            + self.render_ms
    }
}

/// Throttled (4–10Hz) numeric telemetry snapshot to avoid noisy UI jitter and redundant formatting.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ThrottledNumericReadout {
    pub fps: f32,
    pub bitrate_mbps: f32,
    pub packet_loss_percent: f32,
    pub fec_recovered_shards: u64,
    pub audio_fec_recovered: u64,
    pub rtt_source: RttSource,
    pub pli_requests_sent: u64,
    pub hw_decoder_recoveries: u64,
    pub main_loop_stalls: u64,
    pub max_main_loop_stall_ms: f32,
    pub clipboard_stalls: u64,
    pub waterfall: LatencyWaterfall,
}

/// Zero-allocation fixed-capacity 120-frame frame-time oscilloscope & link telemetry model
/// shared across Desktop (`egui`), Android (`Compose`), and Web UIs.
#[derive(Debug, Clone)]
pub struct TelemetryHudModel {
    pub link_kind: LinkProfileKind,
    pub derp_region: Option<String>,
    pub max_udp_payload_bytes: usize,
    pub fps: f32,
    pub bitrate_mbps: f32,
    pub packet_loss_percent: f32,
    pub fec_recovered_shards: u64,
    pub audio_fec_recovered: u64,
    pub rtt_source: RttSource,
    pub pli_requests_sent: u64,
    pub hw_decoder_recoveries: u64,
    pub main_loop_stalls: u64,
    pub max_main_loop_stall_ms: f32,
    pub clipboard_stalls: u64,
    pub render_path_label: String,
    pub waterfall: LatencyWaterfall,

    // Pre-allocated fixed-size ring buffer: ZERO heap allocations on the 120-240fps hot path!
    frame_times_ms: [f32; Self::DEFAULT_HISTORY_LEN],
    head: usize,
    len: usize,
    has_live_rtt_sample: bool,

    // Numeric UI readout throttling (default 8 Hz = 125ms)
    numeric_refresh_interval: Duration,
    last_numeric_refresh: Option<Instant>,
    cached_readout: ThrottledNumericReadout,
}

impl TelemetryHudModel {
    pub const DEFAULT_HISTORY_LEN: usize = 120;
    pub const DEFAULT_NUMERIC_REFRESH_MS: u64 = 125; // 8 Hz (inside 4-10Hz target)

    pub fn new(link_kind: LinkProfileKind, max_udp_payload_bytes: usize) -> Self {
        Self {
            link_kind,
            derp_region: None,
            max_udp_payload_bytes,
            fps: 0.0,
            bitrate_mbps: 0.0,
            packet_loss_percent: 0.0,
            fec_recovered_shards: 0,
            audio_fec_recovered: 0,
            rtt_source: RttSource::Unknown,
            pli_requests_sent: 0,
            hw_decoder_recoveries: 0,
            main_loop_stalls: 0,
            max_main_loop_stall_ms: 0.0,
            clipboard_stalls: 0,
            render_path_label: "Multi-Plane Upload".into(),
            waterfall: LatencyWaterfall::default(),
            frame_times_ms: [0.0; Self::DEFAULT_HISTORY_LEN],
            head: 0,
            len: 0,
            has_live_rtt_sample: false,
            numeric_refresh_interval: Duration::from_millis(Self::DEFAULT_NUMERIC_REFRESH_MS),
            last_numeric_refresh: None,
            cached_readout: ThrottledNumericReadout::default(),
        }
    }

    /// Update network RTT with EWMA smoothing (`alpha = 0.25`) while immediately snapping on the
    /// first live sample or when transitioning from TCP fallback to the true UDP data path.
    pub fn update_rtt_ewma(&mut self, sample_ms: f32, source: RttSource) {
        if !sample_ms.is_finite() || sample_ms < 0.0 {
            return;
        }
        let clamped = sample_ms.min(10_000.0);
        if !self.has_live_rtt_sample || self.rtt_source != source {
            self.waterfall.network_rtt_ms = clamped;
            self.has_live_rtt_sample = true;
            self.rtt_source = source;
        } else {
            const ALPHA: f32 = 0.25;
            self.waterfall.network_rtt_ms =
                self.waterfall.network_rtt_ms * (1.0 - ALPHA) + clamped * ALPHA;
        }
    }

    /// Record a UI/main-loop stall exceeding 100ms for in-stream diagnostic display.
    pub fn record_main_loop_stall(&mut self, stall_ms: f32) {
        if stall_ms.is_finite() && stall_ms > 0.0 {
            self.main_loop_stalls = self.main_loop_stalls.saturating_add(1);
            if stall_ms > self.max_main_loop_stall_ms {
                self.max_main_loop_stall_ms = stall_ms;
            }
        }
    }

    /// Push a frame interval sample into the pre-allocated fixed ring buffer (O(1), zero alloc).
    /// Computes responsive instantaneous FPS over the most recent 16 frames (so exiting static
    /// desktop downclocking snaps back to full FPS immediately instead of lagging behind 120 stale frames).
    pub fn push_frame_time_ms(&mut self, dt_ms: f32) {
        self.frame_times_ms[self.head] = dt_ms;
        self.head = (self.head + 1) % Self::DEFAULT_HISTORY_LEN;
        if self.len < Self::DEFAULT_HISTORY_LEN {
            self.len += 1;
        }
        if self.len > 0 {
            let win = self.len.min(16);
            let mut sum = 0.0f32;
            for back in 1..=win {
                let idx =
                    (self.head + Self::DEFAULT_HISTORY_LEN - back) % Self::DEFAULT_HISTORY_LEN;
                sum += self.frame_times_ms[idx];
            }
            let avg = sum / win as f32;
            if avg > 0.0 {
                self.fps = 1000.0 / avg;
            }
        }
    }

    pub fn sample_count(&self) -> usize {
        self.len
    }

    /// Copy samples in chronological order (oldest -> newest) into a caller-owned fixed stack slice.
    pub fn copy_ordered_samples(&self, out: &mut [f32; Self::DEFAULT_HISTORY_LEN]) -> usize {
        if self.len == 0 {
            return 0;
        }
        let start = if self.len < Self::DEFAULT_HISTORY_LEN {
            0
        } else {
            self.head
        };
        for (dst_idx, slot) in out.iter_mut().take(self.len).enumerate() {
            let src_idx = (start + dst_idx) % Self::DEFAULT_HISTORY_LEN;
            *slot = self.frame_times_ms[src_idx];
        }
        self.len
    }

    /// Return throttled (8 Hz) numeric telemetry values for HUD rendering.
    pub fn throttled_readout(&mut self, now: Instant) -> ThrottledNumericReadout {
        let should_update = match self.last_numeric_refresh {
            None => true,
            Some(prev) => now.saturating_duration_since(prev) >= self.numeric_refresh_interval,
        };
        if should_update {
            self.last_numeric_refresh = Some(now);
            self.cached_readout = ThrottledNumericReadout {
                fps: self.fps,
                bitrate_mbps: self.bitrate_mbps,
                packet_loss_percent: self.packet_loss_percent,
                fec_recovered_shards: self.fec_recovered_shards,
                audio_fec_recovered: self.audio_fec_recovered,
                rtt_source: self.rtt_source,
                pli_requests_sent: self.pli_requests_sent,
                hw_decoder_recoveries: self.hw_decoder_recoveries,
                main_loop_stalls: self.main_loop_stalls,
                max_main_loop_stall_ms: self.max_main_loop_stall_ms,
                clipboard_stalls: self.clipboard_stalls,
                waterfall: self.waterfall.clone(),
            };
        }
        self.cached_readout.clone()
    }
}
