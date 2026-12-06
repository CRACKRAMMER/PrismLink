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
///
/// Combines delay-based RTT-gradient congestion detection (to prevent Wi-Fi / Tailscale TUN
/// queue buildup before packet loss occurs) with loss-driven multiplicative decrease & FEC boost.
pub struct AbrController {
    profile: LinkProfile,
    user_target_ceiling_kbps: Option<u32>,
    current_bitrate_kbps: u32,
    current_fec_permille: u16,
    stable_windows: u32,
    min_rtt_us: Option<u32>,
    elevated_rtt_windows: u32,
    sustained_elevated_count: u32,
}

impl AbrController {
    pub fn new(profile: LinkProfile) -> Self {
        let default_br = profile.default_bitrate_kbps;
        Self::new_inner(profile, default_br, None)
    }

    /// Seed the controller from the user's negotiated target bitrate (clamped to LinkProfile bounds)
    /// so ABR recovers up to that ceiling without overriding it to 150 Mbps (H18).
    pub fn new_with_initial_bitrate(profile: LinkProfile, initial_bitrate_kbps: u32) -> Self {
        let clamped =
            initial_bitrate_kbps.clamp(profile.min_bitrate_kbps, profile.max_bitrate_kbps);
        Self::new_inner(profile, clamped, Some(clamped))
    }

    fn new_inner(
        profile: LinkProfile,
        initial_bitrate_kbps: u32,
        user_target_ceiling_kbps: Option<u32>,
    ) -> Self {
        let current_bitrate_kbps =
            initial_bitrate_kbps.clamp(profile.min_bitrate_kbps, profile.max_bitrate_kbps);
        let current_fec_permille = profile.base_fec_ratio_permille;
        Self {
            profile,
            user_target_ceiling_kbps,
            current_bitrate_kbps,
            current_fec_permille,
            stable_windows: 0,
            min_rtt_us: None,
            elevated_rtt_windows: 0,
            sustained_elevated_count: 0,
        }
    }

    fn effective_max_bitrate_kbps(&self) -> u32 {
        self.user_target_ceiling_kbps
            .map(|c| c.clamp(self.profile.min_bitrate_kbps, self.profile.max_bitrate_kbps))
            .unwrap_or(self.profile.max_bitrate_kbps)
    }

    pub fn set_link_profile(&mut self, profile: LinkProfile) {
        self.profile = profile;
        let max_kbps = self.effective_max_bitrate_kbps();
        self.current_bitrate_kbps = self
            .current_bitrate_kbps
            .clamp(self.profile.min_bitrate_kbps, max_kbps);
        self.current_fec_permille = self.profile.base_fec_ratio_permille;
        self.stable_windows = 0;
        self.min_rtt_us = None;
        self.elevated_rtt_windows = 0;
        self.sustained_elevated_count = 0;
    }

    pub fn set_target_bitrate_kbps(&mut self, bitrate_kbps: u32) {
        let clamped =
            bitrate_kbps.clamp(self.profile.min_bitrate_kbps, self.profile.max_bitrate_kbps);
        self.user_target_ceiling_kbps = Some(clamped);
        self.current_bitrate_kbps = clamped;
    }

    pub fn current_bitrate_kbps(&self) -> u32 {
        self.current_bitrate_kbps
    }

    pub fn current_fec_permille(&self) -> u16 {
        self.current_fec_permille
    }

    /// Update bitrate and dynamic RS-FEC parity ratio from latest telemetry window.
    pub fn on_telemetry(&mut self, sample: NetworkTelemetry) -> AbrDecision {
        let max_kbps = self.effective_max_bitrate_kbps();
        // Track baseline minimum RTT (only non-zero samples), adapting after sustained route shifts.
        let rtt_congested = if sample.rtt_us > 0 {
            let min_rtt = match self.min_rtt_us {
                Some(prev) => {
                    let next = prev.min(sample.rtt_us);
                    self.min_rtt_us = Some(next);
                    next
                }
                None => {
                    self.min_rtt_us = Some(sample.rtt_us);
                    sample.rtt_us
                }
            };
            // Delay-based queuing threshold: RTT rises above baseline by > max(15ms, 50% of baseline)
            // OR jitter exceeds 20ms.
            let queue_threshold = min_rtt.saturating_add((min_rtt / 2).max(15_000));
            let congested = sample.rtt_us > queue_threshold || sample.jitter_us > 20_000;
            if congested {
                self.sustained_elevated_count = self.sustained_elevated_count.saturating_add(1);
                if self.sustained_elevated_count >= 8
                    && let Some(prev) = self.min_rtt_us
                {
                    let drifted = ((u64::from(prev) * 3 + u64::from(sample.rtt_us)) / 4) as u32;
                    self.min_rtt_us = Some(drifted);
                    self.sustained_elevated_count = 0;
                }
            } else {
                self.sustained_elevated_count = 0;
            }
            congested
        } else {
            self.sustained_elevated_count = 0;
            false
        };

        // 1. Severe loss or unrecovered frames -> immediate 20% multiplicative decrease + FEC boost.
        if sample.unrecovered_frames > 0 || sample.packet_loss_permille >= 30 {
            self.stable_windows = 0;
            self.elevated_rtt_windows = 0;
            let reduced = (self.current_bitrate_kbps * 80) / 100;
            self.current_bitrate_kbps = reduced.clamp(self.profile.min_bitrate_kbps, max_kbps);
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

        // 2. Mild loss (0.5% - 3%): hold bitrate and boost FEC to stay loss-free.
        if sample.packet_loss_permille > 5 {
            self.stable_windows = 0;
            self.elevated_rtt_windows = 0;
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

        // 3. Delay-based early congestion backoff before bufferbloat turns into packet drops.
        if rtt_congested {
            self.stable_windows = 0;
            self.elevated_rtt_windows += 1;
            if self.elevated_rtt_windows >= 2 {
                let reduced = (self.current_bitrate_kbps * 90) / 100;
                self.current_bitrate_kbps = reduced.clamp(self.profile.min_bitrate_kbps, max_kbps);
                self.elevated_rtt_windows = 0;
            }
            return AbrDecision {
                target_bitrate_kbps: self.current_bitrate_kbps,
                fec_ratio_permille: self.current_fec_permille,
                request_idr: false,
            };
        }

        self.elevated_rtt_windows = 0;

        // 4. Clean link: slowly probe bitrate upward (capped at user ceiling) and relax FEC.
        self.stable_windows += 1;
        if self.stable_windows >= 3 {
            let step = (max_kbps / 20).max(1_000);
            self.current_bitrate_kbps =
                (self.current_bitrate_kbps + step).clamp(self.profile.min_bitrate_kbps, max_kbps);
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
