use serde::{Deserialize, Serialize};

use crate::packet::VIDEO_TOTAL_OVERHEAD;

/// Three-tier adaptive network link profile locked by PrismLink engineering rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LinkProfileKind {
    /// Physical LAN direct path (MTU 1500, bypasses TUN copy).
    LanDirect,
    /// Tailscale WireGuard P2P direct path (strict MTU 1280 discipline).
    TailscaleP2p,
    /// Tailscale public DERP relay emergency fallback.
    TailscaleDerp,
}

/// Complete link profile parameter set governing MTU ceiling, FEC shard alignment, bitrate & input coalescing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkProfile {
    pub kind: LinkProfileKind,
    /// Strict UDP payload ceiling in bytes (1420 / 1180 / 1150).
    pub max_udp_payload_bytes: usize,
    /// Aligned video RS-FEC shard payload size in bytes (1344 / 1120 / 1088).
    /// Always satisfies `VIDEO_TOTAL_OVERHEAD (60B) + video_shard_bytes <= max_udp_payload_bytes`.
    pub video_shard_bytes: usize,
    pub max_bitrate_kbps: u32,
    pub min_bitrate_kbps: u32,
    pub default_bitrate_kbps: u32,
    /// Baseline RS-FEC redundancy ratio in permille (50 = 5%, 150 = 15%).
    pub base_fec_ratio_permille: u16,
    pub max_fec_ratio_permille: u16,
    /// High-frequency mouse coalescing interval in microseconds.
    pub mouse_coalesce_us: u32,
    pub wol_capable: bool,
    pub derp_region: Option<String>,
}

impl LinkProfile {
    // Hard-locked UDP payload ceilings from AGENTS.md
    pub const LAN_MAX_UDP_PAYLOAD: usize = 1420;
    pub const TAILSCALE_P2P_MAX_UDP_PAYLOAD: usize = 1180;
    pub const TAILSCALE_DERP_MAX_UDP_PAYLOAD: usize = 1150;

    // 32B/64B SIMD-aligned video RS-FEC shard sizes (overhead = 20B outer + 24B video inner + 16B GCM = 60B)
    /// 1344B = 21 * 64B (64B & 32B aligned); wire UDP payload = 1404B <= 1420B.
    pub const LAN_VIDEO_SHARD_BYTES: usize = 1344;
    /// 1120B = 35 * 32B (32B aligned); wire UDP payload = 1180B <= 1180B.
    pub const TAILSCALE_P2P_VIDEO_SHARD_BYTES: usize = 1120;
    /// 1088B = 17 * 64B (64B & 32B aligned); wire UDP payload = 1148B <= 1150B.
    pub const TAILSCALE_DERP_VIDEO_SHARD_BYTES: usize = 1088;

    pub fn lan_direct() -> Self {
        Self {
            kind: LinkProfileKind::LanDirect,
            max_udp_payload_bytes: Self::LAN_MAX_UDP_PAYLOAD,
            video_shard_bytes: Self::LAN_VIDEO_SHARD_BYTES,
            max_bitrate_kbps: 150_000,
            min_bitrate_kbps: 15_000,
            default_bitrate_kbps: 80_000,
            base_fec_ratio_permille: 50,
            max_fec_ratio_permille: 150,
            mouse_coalesce_us: 750,
            wol_capable: true,
            derp_region: None,
        }
    }

    pub fn tailscale_p2p() -> Self {
        Self {
            kind: LinkProfileKind::TailscaleP2p,
            max_udp_payload_bytes: Self::TAILSCALE_P2P_MAX_UDP_PAYLOAD,
            video_shard_bytes: Self::TAILSCALE_P2P_VIDEO_SHARD_BYTES,
            max_bitrate_kbps: 60_000,
            min_bitrate_kbps: 20_000,
            default_bitrate_kbps: 35_000,
            base_fec_ratio_permille: 120,
            max_fec_ratio_permille: 200,
            mouse_coalesce_us: 1_750,
            wol_capable: false,
            derp_region: None,
        }
    }

    pub fn tailscale_derp(region: Option<String>) -> Self {
        Self {
            kind: LinkProfileKind::TailscaleDerp,
            max_udp_payload_bytes: Self::TAILSCALE_DERP_MAX_UDP_PAYLOAD,
            video_shard_bytes: Self::TAILSCALE_DERP_VIDEO_SHARD_BYTES,
            max_bitrate_kbps: 15_000,
            min_bitrate_kbps: 5_000,
            default_bitrate_kbps: 10_000,
            base_fec_ratio_permille: 180,
            max_fec_ratio_permille: 250,
            mouse_coalesce_us: 4_000,
            wol_capable: false,
            derp_region: region,
        }
    }

    pub fn is_valid(&self) -> bool {
        self.video_shard_bytes > 0
            && self.video_shard_bytes.is_multiple_of(32)
            && self.video_shard_bytes + VIDEO_TOTAL_OVERHEAD <= self.max_udp_payload_bytes
    }

    pub fn is_derp_relay(&self) -> bool {
        self.kind == LinkProfileKind::TailscaleDerp
    }
}
