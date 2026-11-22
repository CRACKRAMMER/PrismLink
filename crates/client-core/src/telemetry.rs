use std::time::{Duration, Instant};

use prismlink_protocol::LinkProfileKind;
use serde::{Deserialize, Serialize};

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
    pub render_path_label: String,
    pub waterfall: LatencyWaterfall,

    // Pre-allocated fixed-size ring buffer: ZERO heap allocations on the 120-240fps hot path!
    frame_times_ms: [f32; Self::DEFAULT_HISTORY_LEN],
    head: usize,
    len: usize,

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
            render_path_label: "Multi-Plane Upload".into(),
            waterfall: LatencyWaterfall::default(),
            frame_times_ms: [0.0; Self::DEFAULT_HISTORY_LEN],
            head: 0,
            len: 0,
            numeric_refresh_interval: Duration::from_millis(Self::DEFAULT_NUMERIC_REFRESH_MS),
            last_numeric_refresh: None,
            cached_readout: ThrottledNumericReadout::default(),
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
                waterfall: self.waterfall.clone(),
            };
        }
        self.cached_readout.clone()
    }
}
