use prismlink_protocol::LinkProfile;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkTelemetry {
    pub rtt_us: u32,
    pub jitter_us: u32,
    /// Observed pre-FEC packet loss in permille (e.g., 25 = 2.5%).
    pub packet_loss_permille: u16,
    /// Unrecoverable frames dropped in the last sampling window.
    pub unrecovered_frames: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AbrDecision {
    pub target_bitrate_kbps: u32,
    pub fec_ratio_permille: u16,
    pub request_idr: bool,
}

/// Adaptive Bitrate & Dynamic RS-FEC controller strictly bounded by the active `LinkProfile`.
pub struct AbrController {
    profile: LinkProfile,
    current_bitrate_kbps: u32,
    current_fec_permille: u16,
    stable_windows: u32,
}

impl AbrController {
    pub fn new(profile: LinkProfile) -> Self {
        let current_bitrate_kbps = profile.default_bitrate_kbps;
        let current_fec_permille = profile.base_fec_ratio_permille;
        Self {
            profile,
            current_bitrate_kbps,
            current_fec_permille,
            stable_windows: 0,
        }
    }

    pub fn set_link_profile(&mut self, profile: LinkProfile) {
        self.current_bitrate_kbps = self
            .current_bitrate_kbps
            .clamp(profile.min_bitrate_kbps, profile.max_bitrate_kbps);
        self.current_fec_permille = profile.base_fec_ratio_permille;
        self.profile = profile;
        self.stable_windows = 0;
    }

    pub fn current_bitrate_kbps(&self) -> u32 {
        self.current_bitrate_kbps
    }

    pub fn current_fec_permille(&self) -> u16 {
        self.current_fec_permille
    }

    /// Update bitrate and dynamic RS-FEC parity ratio from latest telemetry window.
    pub fn on_telemetry(&mut self, sample: NetworkTelemetry) -> AbrDecision {
        // React immediately to packet loss or unrecovered frames (multiplicative decrease + FEC boost).
        if sample.unrecovered_frames > 0 || sample.packet_loss_permille >= 30 {
            self.stable_windows = 0;
            let reduced = (self.current_bitrate_kbps * 80) / 100;
            self.current_bitrate_kbps =
                reduced.clamp(self.profile.min_bitrate_kbps, self.profile.max_bitrate_kbps);
            let target_fec = sample
                .packet_loss_permille
                .saturating_mul(2)
                .max(self.profile.base_fec_ratio_permille);
            self.current_fec_permille = target_fec.clamp(
                self.profile.base_fec_ratio_permille,
                self.profile.max_fec_ratio_permille,
            );
            return AbrDecision {
                target_bitrate_kbps: self.current_bitrate_kbps,
                fec_ratio_permille: self.current_fec_permille,
                request_idr: sample.unrecovered_frames > 0,
            };
        }

        // Mild loss (< 3%): keep bitrate steady or gently increase FEC to stay loss-free.
        if sample.packet_loss_permille > 5 {
            self.stable_windows = 0;
            let boosted = self
                .profile
                .base_fec_ratio_permille
                .max(sample.packet_loss_permille.saturating_mul(2));
            self.current_fec_permille = boosted.min(self.profile.max_fec_ratio_permille);
            return AbrDecision {
                target_bitrate_kbps: self.current_bitrate_kbps,
                fec_ratio_permille: self.current_fec_permille,
                request_idr: false,
            };
        }

        // Clean link: slowly probe bitrate upward and relax FEC back to profile baseline.
        self.stable_windows += 1;
        if self.stable_windows >= 3 {
            let step = (self.profile.max_bitrate_kbps / 20).max(1_000);
            self.current_bitrate_kbps = (self.current_bitrate_kbps + step)
                .clamp(self.profile.min_bitrate_kbps, self.profile.max_bitrate_kbps);
            self.current_fec_permille = self
                .current_fec_permille
                .saturating_sub(10)
                .max(self.profile.base_fec_ratio_permille);
            self.stable_windows = 0;
        }

        AbrDecision {
            target_bitrate_kbps: self.current_bitrate_kbps,
            fec_ratio_permille: self.current_fec_permille,
            request_idr: false,
        }
    }
}
