use prismlink_protocol::LinkProfileKind;

/// Precision Telemetry Dark — PrismLink's unified visual design tokens
/// shared across Desktop (`egui`), Android (`Jetpack Compose`), and Web (`Vite`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgbColor(pub u8, pub u8, pub u8);

impl RgbColor {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn to_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.0, self.1, self.2)
    }
}

#[allow(dead_code)]
pub struct PrecisionTelemetryPalette;

#[allow(dead_code)]
impl PrecisionTelemetryPalette {
    /// Deep obsidian canvas background (`#0B0E14`).
    pub const CANVAS_BG: RgbColor = RgbColor(0x0B, 0x0E, 0x14);
    /// Elevated host card surface (`#121722`).
    pub const CARD_SURFACE: RgbColor = RgbColor(0x12, 0x17, 0x22);
    /// Translucent in-stream HUD surface (`#161D2B`).
    pub const HUD_OVERLAY: RgbColor = RgbColor(0x16, 0x1D, 0x2B);
    /// Subtle 1px hairline border (`#232D3F`).
    pub const HAIRLINE_BORDER: RgbColor = RgbColor(0x23, 0x2D, 0x3F);
    /// Primary Prism accent start (`#38BDF8`) & end (`#818CF8`).
    pub const PRISM_ACCENT_CYAN: RgbColor = RgbColor(0x38, 0xBD, 0xF8);
    pub const PRISM_ACCENT_INDIGO: RgbColor = RgbColor(0x81, 0x8C, 0xF8);

    /// Semantic link path status badges.
    pub const LINK_LAN_EMERALD: RgbColor = RgbColor(0x10, 0xB9, 0x81);
    pub const LINK_TAILSCALE_CYAN: RgbColor = RgbColor(0x06, 0xB6, 0xD4);
    pub const LINK_DERP_AMBER: RgbColor = RgbColor(0xF5, 0x9E, 0x0B);

    pub const fn link_badge_color(kind: LinkProfileKind) -> RgbColor {
        match kind {
            LinkProfileKind::LanDirect => Self::LINK_LAN_EMERALD,
            LinkProfileKind::TailscaleP2p => Self::LINK_TAILSCALE_CYAN,
            LinkProfileKind::TailscaleDerp => Self::LINK_DERP_AMBER,
        }
    }

    pub const fn link_badge_label(kind: LinkProfileKind) -> &'static str {
        match kind {
            LinkProfileKind::LanDirect => "LAN Direct",
            LinkProfileKind::TailscaleP2p => "Tailscale P2P",
            LinkProfileKind::TailscaleDerp => "Tailscale DERP",
        }
    }
}

/// Runtime HUD visual theme synchronized from Desktop Launcher over JSON-Lines IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HudTheme {
    #[default]
    Dark,
    Light,
}

impl HudTheme {
    pub fn parse(s: &str) -> Self {
        let lower = s.trim().to_ascii_lowercase();
        if lower == "light" {
            Self::Light
        } else if lower == "dark" {
            Self::Dark
        } else {
            Self::detect_system()
        }
    }

    pub fn detect_system() -> Self {
        // Respect Linux GTK/KDE theme hints when launched standalone in `system` mode;
        // when launched from Desktop Launcher over IPC, Launcher passes the resolved OS color-scheme.
        if let Ok(theme) = std::env::var("GTK_THEME")
            && theme.to_ascii_lowercase().contains("light")
            && !theme.to_ascii_lowercase().contains("dark")
        {
            return Self::Light;
        }
        Self::Dark
    }
}

/// Runtime HUD locale synchronized from Desktop Launcher over JSON-Lines IPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HudLocale {
    #[default]
    ZhCn,
    En,
}

impl HudLocale {
    pub fn parse(s: &str) -> Self {
        let lower = s.trim().to_ascii_lowercase();
        if lower.starts_with("en") {
            Self::En
        } else if lower.starts_with("zh") {
            Self::ZhCn
        } else {
            Self::detect_system()
        }
    }

    pub fn detect_system() -> Self {
        for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
            if let Ok(val) = std::env::var(var)
                && !val.trim().is_empty()
            {
                return if val.to_ascii_lowercase().starts_with("zh") {
                    Self::ZhCn
                } else {
                    Self::En
                };
            }
        }
        Self::En
    }

    pub fn is_zh(self) -> bool {
        matches!(self, Self::ZhCn)
    }
}

/// Active tab inside the expanded in-stream HUD drawer (separates daily actions from deep telemetry).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HudDrawerTab {
    #[default]
    QuickControls,
    AdvancedTelemetry,
}

/// Screen anchor position for the compact in-stream HUD (StatusDot / MicroPill / DetailedBar).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HudPosition {
    #[default]
    TopCenter,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl HudPosition {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "top_left" => Self::TopLeft,
            "top_right" => Self::TopRight,
            "bottom_left" => Self::BottomLeft,
            "bottom_right" => Self::BottomRight,
            _ => Self::TopCenter,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TopCenter => "top_center",
            Self::TopLeft => "top_left",
            Self::TopRight => "top_right",
            Self::BottomLeft => "bottom_left",
            Self::BottomRight => "bottom_right",
        }
    }

    pub fn egui_anchor(self) -> (egui::Align2, egui::Vec2) {
        match self {
            Self::TopCenter => (egui::Align2::CENTER_TOP, egui::Vec2::new(0.0, 12.0)),
            Self::TopLeft => (egui::Align2::LEFT_TOP, egui::Vec2::new(14.0, 12.0)),
            Self::TopRight => (egui::Align2::RIGHT_TOP, egui::Vec2::new(-14.0, 12.0)),
            Self::BottomLeft => (egui::Align2::LEFT_BOTTOM, egui::Vec2::new(14.0, -14.0)),
            Self::BottomRight => (egui::Align2::RIGHT_BOTTOM, egui::Vec2::new(-14.0, -14.0)),
        }
    }
}

/// Prism Family (PrismRay-aligned) palette supporting both Obsidian Indigo Dark and Crisp Light.
#[derive(Debug, Clone, Copy)]
pub struct HudPalette {
    pub canvas_bg: RgbColor,
    pub surface_bg: RgbColor,
    pub elevated_bg: RgbColor,
    pub hairline: RgbColor,
    pub text_primary: RgbColor,
    pub text_secondary: RgbColor,
    pub text_muted: RgbColor,
    pub accent: RgbColor,
    pub accent_fg: RgbColor,
    pub status_lan: RgbColor,
    pub status_p2p: RgbColor,
    pub status_derp: RgbColor,
    pub status_danger: RgbColor,
    pub glass_alpha: u8,
}

impl HudPalette {
    pub const fn for_theme(theme: HudTheme) -> Self {
        match theme {
            HudTheme::Dark => Self {
                // PrismRay Dark Tokens (`#0d0e11` / `#141519` / `#1c1e24` / `#5e6ad2`)
                canvas_bg: RgbColor(0x0D, 0x0E, 0x11),
                surface_bg: RgbColor(0x14, 0x15, 0x19),
                elevated_bg: RgbColor(0x1C, 0x1E, 0x24),
                hairline: RgbColor(0x2B, 0x2E, 0x38),
                text_primary: RgbColor(0xF3, 0xF4, 0xF6),
                text_secondary: RgbColor(0x9C, 0xA3, 0xAF),
                text_muted: RgbColor(0x6B, 0x72, 0x80),
                accent: RgbColor(0x5E, 0x6A, 0xD2),
                accent_fg: RgbColor(0xFF, 0xFF, 0xFF),
                status_lan: RgbColor(0x10, 0xB9, 0x81),
                status_p2p: RgbColor(0x38, 0xBD, 0xF8),
                status_derp: RgbColor(0xF5, 0x9E, 0x0B),
                status_danger: RgbColor(0xEF, 0x44, 0x44),
                glass_alpha: 226,
            },
            HudTheme::Light => Self {
                // PrismRay Light Tokens (`#f8f9fa` / `#ffffff` / `#eef0f4` / `#4f46e5`)
                canvas_bg: RgbColor(0xF8, 0xF9, 0xFA),
                surface_bg: RgbColor(0xFF, 0xFF, 0xFF),
                elevated_bg: RgbColor(0xEE, 0xF0, 0xF4),
                hairline: RgbColor(0xDC, 0xDF, 0xE6),
                text_primary: RgbColor(0x11, 0x18, 0x27),
                text_secondary: RgbColor(0x4B, 0x55, 0x63),
                text_muted: RgbColor(0x6B, 0x72, 0x80),
                accent: RgbColor(0x4F, 0x46, 0xE5),
                accent_fg: RgbColor(0xFF, 0xFF, 0xFF),
                status_lan: RgbColor(0x05, 0x96, 0x69),
                status_p2p: RgbColor(0x02, 0x84, 0xC7),
                status_derp: RgbColor(0xD9, 0x77, 0x06),
                status_danger: RgbColor(0xDC, 0x26, 0x26),
                glass_alpha: 238,
            },
        }
    }

    pub fn scaled_alpha(self, opacity_percent: u32, dimmed: bool) -> u8 {
        let base = (opacity_percent.clamp(30, 100) as f32 / 100.0) * f32::from(self.glass_alpha);
        let factor = if dimmed { 0.48 } else { 1.0 };
        (base * factor).round().clamp(48.0, 255.0) as u8
    }

    pub const fn link_color(self, kind: LinkProfileKind) -> RgbColor {
        match kind {
            LinkProfileKind::LanDirect => self.status_lan,
            LinkProfileKind::TailscaleP2p => self.status_p2p,
            LinkProfileKind::TailscaleDerp => self.status_derp,
        }
    }
}

/// In-stream magnetic OSD visibility & presentation state (`Ctrl+Alt+Shift+P` toggles Expanded).
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OsdDisplayMode {
    /// Zen FPS mode: completely hidden until hotkey pressed (ZERO egui CPU/GPU overhead).
    Hidden,
    /// Ultra-minimal live status dot + numeric FPS (`● 60`).
    StatusDot,
    /// Default compact magnetic pill (`● LAN · 60 FPS · 0.3ms · 18.2 Mbps`).
    MicroPill,
    /// Single-row detailed 5-stage telemetry strip.
    DetailedBar,
    /// Expanded floating telemetry sparkline + quick control center.
    ExpandedControlCenter,
}

impl OsdDisplayMode {
    pub fn parse_compact(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "hidden" => Self::Hidden,
            "status_dot" | "dot" => Self::StatusDot,
            "detailed_bar" | "detailed" => Self::DetailedBar,
            "expanded" | "control_center" => Self::ExpandedControlCenter,
            _ => Self::MicroPill,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precision_telemetry_dark_tokens_match_spec() {
        assert_eq!(PrecisionTelemetryPalette::CANVAS_BG.to_hex(), "#0B0E14");
        assert_eq!(PrecisionTelemetryPalette::CARD_SURFACE.to_hex(), "#121722");
        assert_eq!(PrecisionTelemetryPalette::HUD_OVERLAY.to_hex(), "#161D2B");
        assert_eq!(
            PrecisionTelemetryPalette::HAIRLINE_BORDER.to_hex(),
            "#232D3F"
        );
        assert_eq!(
            PrecisionTelemetryPalette::PRISM_ACCENT_CYAN.to_hex(),
            "#38BDF8"
        );
        assert_eq!(
            PrecisionTelemetryPalette::PRISM_ACCENT_INDIGO.to_hex(),
            "#818CF8"
        );
        assert_eq!(
            PrecisionTelemetryPalette::link_badge_label(LinkProfileKind::LanDirect),
            "LAN Direct"
        );
        assert_eq!(
            PrecisionTelemetryPalette::link_badge_color(LinkProfileKind::TailscaleDerp).to_hex(),
            "#F59E0B"
        );
        assert_ne!(
            OsdDisplayMode::Hidden,
            OsdDisplayMode::ExpandedControlCenter
        );
    }
}
