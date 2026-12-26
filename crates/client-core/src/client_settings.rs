use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use prismlink_media_common::{AudioDspConfig, NoiseSuppressionLevel};
use serde::{Deserialize, Serialize};

use crate::ClientError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientPresetMode {
    FpsCompetitive,
    SharpOffice,
    MobileSaver,
    #[default]
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionMode {
    #[default]
    Preset,
    MatchClient,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FpsMode {
    #[default]
    Preset,
    /// Match the physical refresh rate of the target local monitor (clamped by Host encoder max_fps).
    MatchDisplay,
    Custom,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameRateMode {
    /// Dynamic variable frame rate (VFR): Host skips redundant frames on static desktop to save power/bandwidth.
    #[default]
    DynamicVfr,
    /// Constant frame rate (CFR): Host emits frames at a steady `1/fps` cadence even when desktop is idle.
    FixedCfr,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CodecPreference {
    #[default]
    Auto,
    H264,
    Hevc,
    Av1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecoderPreference {
    #[default]
    Auto,
    /// Linux VA-API with DRM_PRIME zero-copy (on Windows/macOS maps to native hardware decode).
    #[serde(alias = "hardware")]
    Vaapi,
    /// FFmpeg Vulkan Video hardware decoding (`AV_HWDEVICE_TYPE_VULKAN`).
    Vulkan,
    /// Symmetric low-delay software decoding.
    Software,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenderBackendPreference {
    #[default]
    Auto,
    Vulkan,
    Compatibility,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChromaPreference {
    #[default]
    Yuv420,
    Yuv444,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayWindowMode {
    #[default]
    Windowed,
    Borderless,
    Fullscreen,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScaleMode {
    #[default]
    AspectFit,
    Native1To1,
    Stretch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorMode {
    /// Hide the local OS cursor over the active remote video canvas so only the Host's embedded
    /// cursor is shown (prevents double-cursor overlap in both FPS and Office modes).
    #[default]
    #[serde(alias = "local_office")]
    RemoteGame,
    /// Keep the local OS cursor visible on top of the remote video stream (high-latency assist).
    DualOverlay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShortcutCaptureScope {
    Never,
    #[default]
    Fullscreen,
    Always,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseMode {
    #[default]
    RelativeGame,
    AbsoluteDesktop,
    /// Smart Hybrid: 1:1 absolute office pointer on desktop, automatically engages exclusive
    /// relative mouse lock when the remote OS hides/confines the cursor (e.g. entering an FPS game),
    /// plus instant manual override via `Ctrl+Alt+Shift+Z`.
    SmartHybrid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MicInputMode {
    Muted,
    #[default]
    PushToTalk,
    Vad,
    Open,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipboardDirection {
    #[default]
    Bidirectional,
    ClientToHost,
    HostToClient,
}

impl ClipboardDirection {
    pub fn to_wire_u32(self) -> u32 {
        match self {
            Self::Bidirectional => 0,
            Self::ClientToHost => 1,
            Self::HostToClient => 2,
        }
    }

    pub fn from_wire_u32(v: u32) -> Self {
        match v {
            1 => Self::ClientToHost,
            2 => Self::HostToClient,
            _ => Self::Bidirectional,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientVideoSettings {
    pub preset: ClientPresetMode,
    pub resolution_mode: ResolutionMode,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub fps_mode: FpsMode,
    pub frame_rate_mode: FrameRateMode,
    /// Continuous bitrate target in kbps (`1_000..=200_000`).
    pub bitrate_kbps: u32,
    pub unlock_bitrate_limit: bool,
    pub abr_enabled: bool,
    pub codec: CodecPreference,
    pub decoder_mode: DecoderPreference,
    pub render_backend: RenderBackendPreference,
    pub chroma: ChromaPreference,
    pub hdr10: bool,
    pub display_mode: DisplayWindowMode,
    /// Optional local output monitor selector on the controlling machine:
    /// `None` / `"auto"` follows the launcher window's monitor (or OS default),
    /// `"primary"` selects the primary display, or `"display:<index>:<name>"` targets a specific monitor.
    pub target_display: Option<String>,
    pub vsync: bool,
    pub frame_pacing: bool,
    pub scale_mode: ScaleMode,
    pub cursor_mode: CursorMode,
    pub show_performance_stats: bool,
}

impl Default for ClientVideoSettings {
    fn default() -> Self {
        Self {
            preset: ClientPresetMode::Custom,
            resolution_mode: ResolutionMode::Preset,
            width: 1920,
            height: 1080,
            fps: 120,
            fps_mode: FpsMode::Preset,
            frame_rate_mode: FrameRateMode::DynamicVfr,
            bitrate_kbps: 50_000,
            unlock_bitrate_limit: false,
            abr_enabled: true,
            codec: CodecPreference::Auto,
            decoder_mode: DecoderPreference::Auto,
            render_backend: RenderBackendPreference::Auto,
            chroma: ChromaPreference::Yuv420,
            hdr10: false,
            display_mode: DisplayWindowMode::Windowed,
            target_display: None,
            vsync: false,
            frame_pacing: false,
            scale_mode: ScaleMode::AspectFit,
            cursor_mode: CursorMode::RemoteGame,
            show_performance_stats: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientSessionSettings {
    pub view_only: bool,
    pub keep_awake: bool,
    pub auto_reconnect: bool,
    pub reconnect_max_attempts: u32,
    pub reconnect_interval_secs: u32,
    pub optimize_game_settings: bool,
    pub quit_app_on_disconnect: bool,
    /// Client opt-in request to auto-unlock the Host lock screen upon connecting
    /// (requires Host `auto_unlock_on_connect = true` + already-paired trust; safe default: false).
    pub auto_unlock_on_connect: bool,
    /// Optional self-hosted `prismlink-relay` server (`host:port`) for off-LAN NAT traversal & roaming.
    pub relay_server: Option<String>,
    /// Optional shared HMAC-SHA256 key for private `prismlink-relay` servers.
    pub relay_key: Option<String>,
}

impl Default for ClientSessionSettings {
    fn default() -> Self {
        Self {
            view_only: false,
            keep_awake: true,
            auto_reconnect: true,
            reconnect_max_attempts: 5,
            reconnect_interval_secs: 3,
            optimize_game_settings: true,
            quit_app_on_disconnect: false,
            auto_unlock_on_connect: false,
            relay_server: None,
            relay_key: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientAudioSettings {
    pub output_device: Option<String>,
    /// Output volume percentage (`0..=200`).
    pub output_volume_percent: u32,
    /// `"2.0"` | `"5.1"` | `"7.1"`
    pub channel_layout: String,
    pub mute_host_speakers: bool,
    pub mute_when_unfocused: bool,
    pub input_device: Option<String>,
    /// Microphone input gain percentage (`0..=200`).
    pub input_gain_percent: u32,
    pub input_mode: MicInputMode,
    /// VAD threshold in dBFS (`-60..=-5`).
    pub vad_threshold_db: i32,
    pub aec3_enabled: bool,
    pub noise_suppression: NoiseSuppressionLevel,
    pub agc_enabled: bool,
    pub hpf_enabled: bool,
}

impl Default for ClientAudioSettings {
    fn default() -> Self {
        Self {
            output_device: None,
            output_volume_percent: 100,
            channel_layout: "2.0".to_owned(),
            mute_host_speakers: false,
            mute_when_unfocused: false,
            input_device: None,
            input_gain_percent: 100,
            input_mode: MicInputMode::PushToTalk,
            vad_threshold_db: -38,
            aec3_enabled: true,
            noise_suppression: NoiseSuppressionLevel::Medium,
            agc_enabled: false,
            hpf_enabled: true,
        }
    }
}

impl ClientAudioSettings {
    pub fn dsp_config(&self) -> AudioDspConfig {
        AudioDspConfig {
            aec3_enabled: self.aec3_enabled,
            noise_suppression: self.noise_suppression,
            agc_enabled: self.agc_enabled,
            hpf_enabled: self.hpf_enabled,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientCameraSettings {
    pub enabled: bool,
    /// `"auto"` | `"synthetic_test"` | platform device path (e.g. `"/dev/video0"`)
    pub device: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

impl Default for ClientCameraSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            device: "auto".to_owned(),
            width: 1280,
            height: 720,
            fps: 30,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientClipboardSettings {
    pub enabled: bool,
    pub direction: ClipboardDirection,
    pub sync_images: bool,
    pub max_item_mb: u32,
    pub rate_limit_mbps: u32,
}

impl Default for ClientClipboardSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            direction: ClipboardDirection::Bidirectional,
            sync_images: true,
            max_item_mb: 16,
            rate_limit_mbps: 16,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileReceiveMode {
    #[default]
    Prompt,
    AutoSave,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientFileTransferSettings {
    pub enabled: bool,
    pub receive_mode: FileReceiveMode,
    pub default_save_dir: String,
    pub max_file_mb: u32,
    /// Smooth pacing rate limit in MB/s (`5..=100`).
    pub rate_limit_mbps: u32,
}

impl Default for ClientFileTransferSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            receive_mode: FileReceiveMode::Prompt,
            default_save_dir: default_downloads_dir().to_string_lossy().into_owned(),
            max_file_mb: 2048,
            rate_limit_mbps: 25,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientInputSettings {
    pub mouse_mode: MouseMode,
    /// Confine the OS cursor to the remote stream window while in fullscreen Office/Absolute mode
    /// (ideal for MOBA/RTS edge-panning on multi-monitor setups without engaging FPS relative lock).
    pub confine_cursor_in_office_fullscreen: bool,
    pub capture_system_shortcuts: ShortcutCaptureScope,
    pub touchscreen_trackpad: bool,
    pub swap_mouse_buttons: bool,
    pub reverse_scroll: bool,
    /// Scroll wheel sensitivity percentage (`50..=300`, `100` = 1.0x native speed).
    pub scroll_sensitivity_percent: u32,
    pub swap_cmd_ctrl: bool,
    pub swap_opt_alt: bool,
    pub gamepad_swap_ab_xy: bool,
    pub gamepad_force_slot1: bool,
    pub gamepad_start_mouse_mode: bool,
    pub gamepad_background_input: bool,
    pub gamepad_rumble: bool,
    pub gamepad_gyro: bool,
    /// Stick deadzone percentage (`0..=40`).
    pub gamepad_deadzone_percent: u32,
}

impl Default for ClientInputSettings {
    fn default() -> Self {
        Self {
            mouse_mode: MouseMode::RelativeGame,
            confine_cursor_in_office_fullscreen: false,
            capture_system_shortcuts: ShortcutCaptureScope::Fullscreen,
            touchscreen_trackpad: false,
            swap_mouse_buttons: false,
            reverse_scroll: false,
            scroll_sensitivity_percent: 100,
            swap_cmd_ctrl: false,
            swap_opt_alt: false,
            gamepad_swap_ab_xy: false,
            gamepad_force_slot1: false,
            gamepad_start_mouse_mode: true,
            gamepad_background_input: false,
            gamepad_rumble: true,
            gamepad_gyro: true,
            gamepad_deadzone_percent: 8,
        }
    }
}

/// Platform-neutral customizable shortcut chord (e.g. `"Ctrl+Alt+Shift+P"`, `"Ctrl+Shift+F1"`, `"RightAlt"`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct KeyChord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub super_key: bool,
    /// Canonical key token: `"A".."Z"`, `"0".."9"`, `"F1".."F12"`, `"RightAlt"`, `"Pause"`, `"Insert"`, `"ScrollLock"`, etc.
    pub key: String,
}

impl KeyChord {
    pub fn new(ctrl: bool, alt: bool, shift: bool, super_key: bool, key: &str) -> Self {
        Self {
            ctrl,
            alt,
            shift,
            super_key,
            key: key.to_owned(),
        }
    }

    pub fn display_label(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.super_key {
            parts.push("Super");
        }
        parts.push(self.key.as_str());
        parts.join("+")
    }

    pub fn normalized_signature(&self) -> String {
        format!(
            "{}:{}:{}:{}:{}",
            u8::from(self.ctrl),
            u8::from(self.alt),
            u8::from(self.shift),
            u8::from(self.super_key),
            self.key.trim().to_ascii_uppercase()
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HotkeyProfile {
    #[default]
    Default,
    /// KDE-safe anti-conflict F-key profile: releases `Ctrl+Alt+Shift` completely
    /// and avoids `Super`/Meta interception by KWin (`Ctrl+Shift+F1..F9` + `RightAlt`).
    #[serde(alias = "moonlight_coexist")]
    KdeSafe,
    Custom,
}

/// All 12 customizable in-stream hotkeys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientHotkeySettings {
    pub profile: HotkeyProfile,
    pub toggle_hud: KeyChord,
    pub toggle_hud_visibility: KeyChord,
    pub toggle_mouse_lock: KeyChord,
    pub show_launcher: KeyChord,
    pub disconnect: KeyChord,
    pub toggle_mic_mute: KeyChord,
    pub push_to_talk: KeyChord,
    pub voice_typing: KeyChord,
    pub toggle_fullscreen: KeyChord,
    pub switch_display: KeyChord,
    pub force_idr: KeyChord,
    pub toggle_shortcut_passthrough: KeyChord,
    pub toggle_clipboard: KeyChord,
}

impl Default for ClientHotkeySettings {
    fn default() -> Self {
        Self::preset_default()
    }
}

impl ClientHotkeySettings {
    pub fn preset_default() -> Self {
        Self {
            profile: HotkeyProfile::Default,
            toggle_hud: KeyChord::new(true, true, true, false, "P"),
            toggle_hud_visibility: KeyChord::new(true, true, true, false, "H"),
            toggle_mouse_lock: KeyChord::new(true, true, true, false, "Z"),
            show_launcher: KeyChord::new(true, true, true, false, "B"),
            disconnect: KeyChord::new(true, true, true, false, "Q"),
            toggle_mic_mute: KeyChord::new(true, true, true, false, "M"),
            push_to_talk: KeyChord::new(false, false, false, false, "RightAlt"),
            voice_typing: KeyChord::new(true, true, true, false, "V"),
            toggle_fullscreen: KeyChord::new(true, true, true, false, "F"),
            switch_display: KeyChord::new(true, true, true, false, "D"),
            force_idr: KeyChord::new(true, true, true, false, "I"),
            toggle_shortcut_passthrough: KeyChord::new(true, true, true, false, "K"),
            toggle_clipboard: KeyChord::new(true, true, false, false, "V"),
        }
    }

    /// KDE Plasma 6 safe anti-conflict F-key preset:
    /// - Zero `Ctrl+Alt+Shift` usage (completely freed to pass through)
    /// - Zero `Super` key usage (immune to KWin Meta interception when capture is off)
    /// - Zero collision with KWin `Alt+Shift+F12` compositing toggle
    pub fn preset_kde_safe() -> Self {
        Self {
            profile: HotkeyProfile::KdeSafe,
            toggle_hud: KeyChord::new(true, false, true, false, "F1"),
            toggle_hud_visibility: KeyChord::new(true, false, true, false, "F10"),
            toggle_mouse_lock: KeyChord::new(true, false, true, false, "F2"),
            show_launcher: KeyChord::new(true, false, true, false, "F11"),
            disconnect: KeyChord::new(true, false, true, false, "F3"),
            toggle_mic_mute: KeyChord::new(true, false, true, false, "F4"),
            push_to_talk: KeyChord::new(false, false, false, false, "RightAlt"),
            voice_typing: KeyChord::new(true, false, true, false, "F5"),
            toggle_fullscreen: KeyChord::new(true, false, true, false, "F6"),
            switch_display: KeyChord::new(true, false, true, false, "F7"),
            force_idr: KeyChord::new(true, false, true, false, "F8"),
            toggle_shortcut_passthrough: KeyChord::new(true, false, true, false, "F9"),
            toggle_clipboard: KeyChord::new(true, false, true, false, "F12"),
        }
    }

    pub fn named_bindings(&self) -> [(&'static str, &KeyChord); 13] {
        [
            ("toggle_hud", &self.toggle_hud),
            ("toggle_hud_visibility", &self.toggle_hud_visibility),
            ("toggle_mouse_lock", &self.toggle_mouse_lock),
            ("show_launcher", &self.show_launcher),
            ("disconnect", &self.disconnect),
            ("toggle_mic_mute", &self.toggle_mic_mute),
            ("push_to_talk", &self.push_to_talk),
            ("voice_typing", &self.voice_typing),
            ("toggle_fullscreen", &self.toggle_fullscreen),
            ("switch_display", &self.switch_display),
            ("force_idr", &self.force_idr),
            (
                "toggle_shortcut_passthrough",
                &self.toggle_shortcut_passthrough,
            ),
            ("toggle_clipboard", &self.toggle_clipboard),
        ]
    }

    /// Detect duplicate chord bindings across all 11 actions.
    pub fn find_conflicts(&self) -> Vec<(String, String, String)> {
        let mut seen: HashMap<String, &'static str> = HashMap::new();
        let mut conflicts = Vec::new();
        for (name, chord) in self.named_bindings() {
            let sig = chord.normalized_signature();
            if let Some(prev) = seen.get(&sig) {
                conflicts.push(((*prev).to_owned(), name.to_owned(), chord.display_label()));
            } else {
                seen.insert(sig, name);
            }
        }
        conflicts
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientUiSettings {
    /// `"system"` | `"dark"` | `"light"`
    pub theme: String,
    /// `"system"` | `"zh-CN"` | `"en"` (legacy `"auto"` accepted as `"system"`)
    pub locale: String,
    /// `"hidden"` | `"status_dot"` | `"micro_pill"` | `"detailed_bar"`
    pub hud_default_mode: String,
    /// `"top_center"` | `"top_left"` | `"top_right"` | `"bottom_left"` | `"bottom_right"`
    pub hud_position: String,
    /// HUD surface opacity percentage (`30..=100`).
    pub hud_opacity_percent: u32,
    /// `"windowed"` | `"maximized"` | `"fullscreen"`
    pub gui_display_mode: String,
    pub show_connection_warnings: bool,
    pub show_config_warnings: bool,
    pub auto_discover_lan: bool,
    pub auto_detect_blocked: bool,
    /// Master toggle for allowing this machine to accept incoming remote control connections.
    /// Defaults to `false` on first install so no host ports open silently; remembered once enabled.
    pub allow_remote_control: bool,
    /// When remote control is active, closing the main window hides to the system tray instead of exiting.
    pub minimize_to_tray_on_close: bool,
    /// Show this machine in the remote host discovery list (default: `false`; enable only for single-machine debugging).
    pub show_self_in_host_list: bool,
}

impl Default for ClientUiSettings {
    fn default() -> Self {
        Self {
            theme: "system".to_owned(),
            locale: "system".to_owned(),
            hud_default_mode: "micro_pill".to_owned(),
            hud_position: "top_center".to_owned(),
            hud_opacity_percent: 88,
            gui_display_mode: "windowed".to_owned(),
            show_connection_warnings: true,
            show_config_warnings: true,
            auto_discover_lan: true,
            auto_detect_blocked: true,
            allow_remote_control: false,
            minimize_to_tray_on_close: true,
            show_self_in_host_list: false,
        }
    }
}

/// Client-side notification preferences for chat, file transfer, unexpected disconnect alerts,
/// and floating popup toast behavior across the Launcher and native streaming window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientNotificationSettings {
    pub enabled: bool,
    pub notify_chat: bool,
    pub notify_file_transfer: bool,
    pub notify_disconnect: bool,
    /// Floating popup notification anchor corner: `"top_right"` (default) | `"bottom_right"`.
    pub toast_position: String,
    /// Auto-dismiss duration in seconds (`5` default; `0` = manual dismiss / sticky; max `30`).
    pub toast_duration_secs: u32,
}

impl Default for ClientNotificationSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            notify_chat: true,
            notify_file_transfer: true,
            notify_disconnect: true,
            toast_position: "top_right".to_owned(),
            toast_duration_secs: 5,
        }
    }
}

impl ClientNotificationSettings {
    /// Normalized floating toast position (`"top_right"` or `"bottom_right"`).
    pub fn normalized_toast_position(&self) -> &'static str {
        match self.toast_position.trim() {
            "bottom_right" => "bottom_right",
            _ => "top_right",
        }
    }

    /// Auto-dismiss timeout (`None` when `0` = manual dismiss; otherwise `1..=30` seconds).
    pub fn toast_timeout(&self) -> Option<std::time::Duration> {
        if self.toast_duration_secs == 0 {
            None
        } else {
            Some(std::time::Duration::from_secs(u64::from(
                self.toast_duration_secs.clamp(1, 30),
            )))
        }
    }
}

/// User-defined reusable streaming configuration profile persisted in `client.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientProfile {
    pub id: String,
    pub name: String,
    pub video: ClientVideoSettings,
    pub audio_channel_layout: String,
    pub audio_input_mode: MicInputMode,
    pub mouse_mode: MouseMode,
    pub clipboard_enabled: bool,
}

impl Default for ClientProfile {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            video: ClientVideoSettings::default(),
            audio_channel_layout: "2.0".to_owned(),
            audio_input_mode: MicInputMode::PushToTalk,
            mouse_mode: MouseMode::RelativeGame,
            clipboard_enabled: true,
        }
    }
}

/// Optional per-Host overrides configured from the Host Override Drawer without cluttering cards.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostOverrideSettings {
    /// Optional user-defined profile ID bound to this host.
    pub profile_id: Option<String>,
    /// Legacy preset override kept for backward compatibility with older `client.toml` files.
    pub preset: Option<ClientPresetMode>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<u32>,
    pub fps_mode: Option<FpsMode>,
    pub frame_rate_mode: Option<FrameRateMode>,
    pub bitrate_kbps: Option<u32>,
    pub abr_enabled: Option<bool>,
    pub codec: Option<CodecPreference>,
    pub decoder_mode: Option<DecoderPreference>,
    pub render_backend: Option<RenderBackendPreference>,
    pub chroma: Option<ChromaPreference>,
    pub hdr10: Option<bool>,
    pub target_display: Option<String>,
    pub mute_host_speakers: Option<bool>,
    pub view_only: Option<bool>,
    pub auto_unlock_on_connect: Option<bool>,
    pub mouse_mode: Option<MouseMode>,
    pub hotkey_profile: Option<HotkeyProfile>,
}

/// Complete persisted PrismLink Desktop Client configuration (`~/.config/prismlink/client.toml`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientSettings {
    /// Currently selected user-defined profile ID, or `None` for direct manual mode.
    pub active_profile_id: Option<String>,
    /// User-defined saved streaming profiles.
    pub profiles: Vec<ClientProfile>,
    pub video: ClientVideoSettings,
    pub session: ClientSessionSettings,
    pub audio: ClientAudioSettings,
    pub camera: ClientCameraSettings,
    pub clipboard: ClientClipboardSettings,
    pub file_transfer: ClientFileTransferSettings,
    pub input: ClientInputSettings,
    pub hotkeys: ClientHotkeySettings,
    pub notifications: ClientNotificationSettings,
    pub ui: ClientUiSettings,
    pub host_overrides: BTreeMap<String, HostOverrideSettings>,
}

impl ClientSettings {
    /// Snapshot the profile-managed fields of the current live settings into a `ClientProfile`.
    pub fn snapshot_profile(&self, id: String, name: String) -> ClientProfile {
        let mut video = self.video.clone();
        video.preset = ClientPresetMode::Custom;
        ClientProfile {
            id,
            name,
            video,
            audio_channel_layout: self.audio.channel_layout.clone(),
            audio_input_mode: self.audio.input_mode,
            mouse_mode: self.input.mouse_mode,
            clipboard_enabled: self.clipboard.enabled,
        }
    }

    /// Apply a user-defined profile by ID and mark it active.
    pub fn apply_profile(&mut self, profile_id: &str) -> bool {
        let Some(profile) = self.profiles.iter().find(|p| p.id == profile_id).cloned() else {
            return false;
        };
        self.apply_profile_values(&profile);
        self.active_profile_id = Some(profile.id);
        true
    }

    fn apply_profile_values(&mut self, profile: &ClientProfile) {
        let prev_target_display = self.video.target_display.clone();
        self.video = profile.video.clone();
        if self.video.target_display.is_none() {
            self.video.target_display = prev_target_display;
        }
        self.video.preset = ClientPresetMode::Custom;
        self.audio.channel_layout = profile.audio_channel_layout.clone();
        self.audio.input_mode = profile.audio_input_mode;
        self.input.mouse_mode = profile.mouse_mode;
        self.clipboard.enabled = profile.clipboard_enabled;
    }

    /// Returns true if an active profile is selected and live settings have diverged from it.
    pub fn is_active_profile_modified(&self) -> bool {
        let Some(active_id) = self.active_profile_id.as_deref() else {
            return false;
        };
        let Some(profile) = self.profiles.iter().find(|p| p.id == active_id) else {
            return false;
        };
        let mut cur_video = self.video.clone();
        cur_video.preset = ClientPresetMode::Custom;
        cur_video.target_display = None;
        let mut prof_video = profile.video.clone();
        prof_video.preset = ClientPresetMode::Custom;
        prof_video.target_display = None;
        cur_video != prof_video
            || self.audio.channel_layout != profile.audio_channel_layout
            || self.audio.input_mode != profile.audio_input_mode
            || self.input.mouse_mode != profile.mouse_mode
            || self.clipboard.enabled != profile.clipboard_enabled
    }

    /// Save the current live settings as a new profile (or overwrite matching ID) and activate it.
    pub fn save_current_as_profile(&mut self, id: String, name: String) {
        let snap = self.snapshot_profile(id.clone(), name);
        if let Some(existing) = self.profiles.iter_mut().find(|p| p.id == id) {
            *existing = snap;
        } else {
            self.profiles.push(snap);
        }
        self.active_profile_id = Some(id);
    }

    /// Overwrite the currently active profile with the live settings.
    pub fn update_active_profile_from_current(&mut self) -> bool {
        let Some(active_id) = self.active_profile_id.clone() else {
            return false;
        };
        let Some(name) = self
            .profiles
            .iter()
            .find(|p| p.id == active_id)
            .map(|p| p.name.clone())
        else {
            return false;
        };
        self.save_current_as_profile(active_id, name);
        true
    }

    /// Delete a user-defined profile, resetting `active_profile_id` and purging dangling host overrides.
    pub fn delete_profile(&mut self, profile_id: &str) -> bool {
        let before = self.profiles.len();
        self.profiles.retain(|p| p.id != profile_id);
        let removed = self.profiles.len() != before;
        if self.active_profile_id.as_deref() == Some(profile_id) {
            self.active_profile_id = None;
        }
        for ov in self.host_overrides.values_mut() {
            if ov.profile_id.as_deref() == Some(profile_id) {
                ov.profile_id = None;
            }
        }
        removed
    }

    /// Legacy preset helper retained for CLI/protocol interoperability.
    pub fn apply_preset(&mut self, mode: ClientPresetMode) {
        self.video.preset = mode;
        match mode {
            ClientPresetMode::FpsCompetitive => {
                self.video.resolution_mode = ResolutionMode::Preset;
                self.video.width = 1920;
                self.video.height = 1080;
                self.video.fps = 120;
                self.video.bitrate_kbps = 50_000;
                self.video.abr_enabled = true;
                self.video.codec = CodecPreference::Auto;
                self.video.chroma = ChromaPreference::Yuv420;
                self.video.vsync = false;
                self.video.frame_pacing = false;
                self.video.cursor_mode = CursorMode::RemoteGame;
                self.input.mouse_mode = MouseMode::RelativeGame;
                self.audio.channel_layout = "2.0".to_owned();
                self.audio.input_mode = MicInputMode::PushToTalk;
                self.clipboard.enabled = true;
            }
            ClientPresetMode::SharpOffice => {
                self.video.resolution_mode = ResolutionMode::Preset;
                self.video.width = 2560;
                self.video.height = 1440;
                self.video.fps = 60;
                self.video.bitrate_kbps = 35_000;
                self.video.abr_enabled = true;
                self.video.codec = CodecPreference::Auto;
                self.video.chroma = ChromaPreference::Yuv444;
                self.video.vsync = true;
                self.video.frame_pacing = true;
                self.video.cursor_mode = CursorMode::RemoteGame;
                self.input.mouse_mode = MouseMode::AbsoluteDesktop;
                self.audio.channel_layout = "2.0".to_owned();
                self.audio.input_mode = MicInputMode::Vad;
                self.clipboard.enabled = true;
            }
            ClientPresetMode::MobileSaver => {
                self.video.resolution_mode = ResolutionMode::Preset;
                self.video.width = 1280;
                self.video.height = 720;
                self.video.fps = 60;
                self.video.bitrate_kbps = 12_000;
                self.video.abr_enabled = true;
                self.video.codec = CodecPreference::Auto;
                self.video.chroma = ChromaPreference::Yuv420;
                self.video.vsync = false;
                self.video.frame_pacing = true;
                self.video.cursor_mode = CursorMode::RemoteGame;
                self.input.mouse_mode = MouseMode::RelativeGame;
                self.audio.channel_layout = "2.0".to_owned();
                self.audio.input_mode = MicInputMode::PushToTalk;
                self.clipboard.enabled = true;
            }
            ClientPresetMode::Custom => {}
        }
    }

    /// Produce effective settings after layering any per-Host overrides for `host_id`.
    pub fn resolved_for_host(&self, host_id: Option<&str>) -> Self {
        let mut out = self.clone();
        out.video.fps = out.video.fps.clamp(15, 360);
        out.ui.hud_opacity_percent = out.ui.hud_opacity_percent.clamp(30, 100);
        // Auto-unlock is strictly per-device: never inherit a legacy global value when a host_id
        // is known (and default false when absent unless explicitly overridden per host).
        out.session.auto_unlock_on_connect = false;
        let Some(hid) = host_id else {
            return out;
        };
        let Some(ov) = self.host_overrides.get(hid) else {
            return out;
        };
        if let Some(pid) = ov.profile_id.as_deref()
            && let Some(profile) = self.profiles.iter().find(|p| p.id == pid)
        {
            out.apply_profile_values(profile);
            out.active_profile_id = Some(profile.id.clone());
        } else if let Some(p) = ov.preset {
            if p != ClientPresetMode::Custom {
                out.apply_preset(p);
            } else {
                out.video.preset = p;
            }
        }
        if ov.width.is_some() || ov.height.is_some() {
            // Explicit per-host resolution override takes precedence over global MatchClient.
            out.video.resolution_mode = ResolutionMode::Custom;
        }
        if let Some(w) = ov.width {
            out.video.width = w;
        }
        if let Some(h) = ov.height {
            out.video.height = h;
        }
        if let Some(fps) = ov.fps {
            out.video.fps = fps.clamp(15, 360);
            if ov.fps_mode.is_none() {
                out.video.fps_mode = FpsMode::Preset;
            }
        }
        if let Some(fm) = ov.fps_mode {
            out.video.fps_mode = fm;
        }
        if let Some(frm) = ov.frame_rate_mode {
            out.video.frame_rate_mode = frm;
        }
        if let Some(br) = ov.bitrate_kbps {
            out.video.bitrate_kbps = br.clamp(1_000, 200_000);
        }
        if let Some(abr) = ov.abr_enabled {
            out.video.abr_enabled = abr;
        }
        if let Some(c) = ov.codec {
            out.video.codec = c;
        }
        if let Some(d) = ov.decoder_mode {
            out.video.decoder_mode = d;
        }
        if let Some(rb) = ov.render_backend {
            out.video.render_backend = rb;
        }
        if let Some(ch) = ov.chroma {
            out.video.chroma = ch;
        }
        if let Some(hdr) = ov.hdr10 {
            out.video.hdr10 = hdr;
        }
        if let Some(td) = &ov.target_display
            && !td.trim().is_empty()
        {
            out.video.target_display = Some(td.clone());
        }
        if let Some(m) = ov.mute_host_speakers {
            out.audio.mute_host_speakers = m;
        }
        if let Some(vo) = ov.view_only {
            out.session.view_only = vo;
        }
        if let Some(au) = ov.auto_unlock_on_connect {
            out.session.auto_unlock_on_connect = au;
        }
        if let Some(mm) = ov.mouse_mode {
            out.input.mouse_mode = mm;
        }
        if let Some(hp) = ov.hotkey_profile {
            match hp {
                HotkeyProfile::Default => out.hotkeys = ClientHotkeySettings::preset_default(),
                HotkeyProfile::KdeSafe => {
                    out.hotkeys = ClientHotkeySettings::preset_kde_safe();
                }
                HotkeyProfile::Custom => {}
            }
        }
        out
    }

    pub fn load_from_path(path: &Path) -> Result<Self, ClientError> {
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw = std::fs::read_to_string(path)
            .map_err(|e| ClientError::Config(format!("read client settings: {e}")))?;
        toml::from_str(&raw)
            .map_err(|e| ClientError::Config(format!("parse client settings toml: {e}")))
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), ClientError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| ClientError::Config(format!("create config dir: {e}")))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let serialized = toml::to_string_pretty(self)
            .map_err(|e| ClientError::Config(format!("serialize client settings: {e}")))?;
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let base_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("client.toml");
        let tmp = path.with_file_name(format!(".{base_name}.{}.{nonce:x}.tmp", std::process::id()));
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let write_res: std::io::Result<()> = (|| {
            use std::io::Write;
            let mut file = opts.open(&tmp)?;
            file.write_all(serialized.as_bytes())?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp, path)?;
            Ok(())
        })();
        if let Err(e) = write_res {
            let _ = std::fs::remove_file(&tmp);
            return Err(ClientError::Config(format!(
                "write tmp client settings: {e}"
            )));
        }
        Ok(())
    }

    pub fn export_json(&self) -> Result<String, ClientError> {
        let mut redacted = self.clone();
        redacted.session.relay_key = None;
        serde_json::to_string_pretty(&redacted)
            .map_err(|e| ClientError::Config(format!("export client json: {e}")))
    }

    pub fn import_json(raw: &str) -> Result<Self, ClientError> {
        serde_json::from_str(raw)
            .map_err(|e| ClientError::Config(format!("import client json: {e}")))
    }
}

/// Unified cross-platform client configuration directory shared by `client.toml`,
/// `known_hosts.toml`, and `client_identity.key`.
///
/// - Windows: `%APPDATA%\PrismLink` (fallback `%USERPROFILE%\.config\prismlink`)
/// - Unix/macOS: `$XDG_CONFIG_HOME/prismlink` (fallback `$HOME/.config/prismlink`)
pub fn default_client_config_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA")
            && !appdata.is_empty()
        {
            return PathBuf::from(appdata).join("PrismLink");
        }
        if let Some(profile) = std::env::var_os("USERPROFILE")
            && !profile.is_empty()
        {
            return PathBuf::from(profile).join(".config").join("prismlink");
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("prismlink");
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home).join(".config").join("prismlink");
    }
    PathBuf::from(".prismlink-client")
}

pub fn default_client_settings_path() -> PathBuf {
    default_client_config_dir().join("client.toml")
}

pub fn default_downloads_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(profile) = std::env::var_os("USERPROFILE")
            && !profile.is_empty()
        {
            return PathBuf::from(profile).join("Downloads").join("PrismLink");
        }
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home).join("Downloads").join("PrismLink");
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            return PathBuf::from(profile).join("Downloads").join("PrismLink");
        }
    }
    std::env::temp_dir().join("prismlink-downloads")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_settings_toml_json_override_and_hotkey_conflicts() {
        let mut cfg = ClientSettings::default();
        assert_eq!(cfg.ui.theme, "system");
        assert_eq!(cfg.ui.locale, "system");
        assert_eq!(cfg.ui.hud_default_mode, "micro_pill");
        assert_eq!(cfg.ui.hud_position, "top_center");
        assert_eq!(cfg.ui.hud_opacity_percent, 88);
        assert_eq!(cfg.video.preset, ClientPresetMode::Custom);
        assert_eq!(cfg.video.fps, 120);
        assert_eq!(cfg.video.decoder_mode, DecoderPreference::Auto);
        assert_eq!(cfg.video.render_backend, RenderBackendPreference::Auto);
        assert!(cfg.active_profile_id.is_none());
        assert!(cfg.profiles.is_empty());

        // Custom profile creation, modification detection, update, host binding & deletion cleanup
        cfg.video.width = 2560;
        cfg.video.height = 1440;
        cfg.video.fps = 60;
        cfg.video.chroma = ChromaPreference::Yuv444;
        cfg.video.decoder_mode = DecoderPreference::Vulkan;
        cfg.video.render_backend = RenderBackendPreference::Vulkan;
        cfg.input.mouse_mode = MouseMode::AbsoluteDesktop;
        cfg.save_current_as_profile("prof-office".into(), "4K Office".into());
        assert_eq!(cfg.active_profile_id.as_deref(), Some("prof-office"));
        assert!(!cfg.is_active_profile_modified());

        // Tweaking a live parameter keeps profile active and marks it modified
        cfg.video.fps = 90;
        assert_eq!(cfg.active_profile_id.as_deref(), Some("prof-office"));
        assert!(cfg.is_active_profile_modified());
        assert!(cfg.update_active_profile_from_current());
        assert!(!cfg.is_active_profile_modified());

        // Custom high FPS up to 360 and HUD overrides roundtrip
        cfg.video.fps = 240;
        cfg.video.bitrate_kbps = 125_000;
        cfg.video.unlock_bitrate_limit = true;
        cfg.video.abr_enabled = false;
        cfg.ui.hud_default_mode = "detailed_bar".to_owned();
        cfg.ui.hud_position = "bottom_right".to_owned();
        cfg.ui.hud_opacity_percent = 76;
        cfg.audio.output_volume_percent = 165;
        cfg.audio.noise_suppression = NoiseSuppressionLevel::High;
        cfg.audio.agc_enabled = true;
        cfg.hotkeys = ClientHotkeySettings::preset_kde_safe();
        // Verify KDE-safe anti-conflict preset has ZERO conflicts, ZERO Super, ZERO Ctrl+Alt+Shift!
        assert!(cfg.hotkeys.find_conflicts().is_empty());
        for (_, chord) in cfg.hotkeys.named_bindings() {
            assert!(!chord.super_key, "KDE-safe preset must avoid Super");
            assert!(
                !(chord.ctrl && chord.alt && chord.shift),
                "KDE-safe preset must release Ctrl+Alt+Shift"
            );
        }

        // Introduce deliberate conflict and verify detection
        let mut conflicted = cfg.hotkeys.clone();
        conflicted.disconnect = conflicted.toggle_hud.clone();
        assert_eq!(conflicted.find_conflicts().len(), 1);

        // Per-host override resolution using custom profile + field override
        cfg.host_overrides.insert(
            "pl-vm-01".into(),
            HostOverrideSettings {
                profile_id: Some("prof-office".into()),
                width: Some(1280),
                height: Some(720),
                fps: Some(360),
                bitrate_kbps: Some(18_000),
                render_backend: Some(RenderBackendPreference::Compatibility),
                view_only: Some(true),
                ..Default::default()
            },
        );
        let eff = cfg.resolved_for_host(Some("pl-vm-01"));
        assert_eq!(eff.video.width, 1280);
        assert_eq!(eff.video.fps, 360);
        assert_eq!(eff.video.bitrate_kbps, 18_000);
        assert_eq!(eff.video.chroma, ChromaPreference::Yuv444);
        assert_eq!(eff.video.decoder_mode, DecoderPreference::Vulkan);
        assert_eq!(
            eff.video.render_backend,
            RenderBackendPreference::Compatibility
        );
        assert!(eff.session.view_only);
        assert!(!eff.session.auto_unlock_on_connect);

        // Auto-unlock is strictly per-device: legacy global flag MUST NOT leak to other hosts.
        cfg.session.auto_unlock_on_connect = true;
        cfg.host_overrides.insert(
            "pl-vm-unlock".into(),
            HostOverrideSettings {
                auto_unlock_on_connect: Some(true),
                ..Default::default()
            },
        );
        assert!(
            cfg.resolved_for_host(Some("pl-vm-unlock"))
                .session
                .auto_unlock_on_connect
        );
        assert!(
            !cfg.resolved_for_host(Some("pl-vm-01"))
                .session
                .auto_unlock_on_connect
        );
        assert!(
            !cfg.resolved_for_host(Some("pl-vm-other"))
                .session
                .auto_unlock_on_connect
        );
        cfg.session.auto_unlock_on_connect = false;
        cfg.host_overrides.remove("pl-vm-unlock");

        // Atomic TOML roundtrip + JSON export/import roundtrip
        let path = std::env::temp_dir()
            .join(format!("prismlink-client-cfg-{}", std::process::id()))
            .join("client.toml");
        cfg.save_atomic(&path).unwrap();
        let reloaded = ClientSettings::load_from_path(&path).unwrap();
        assert_eq!(reloaded, cfg);

        let exported = reloaded.export_json().unwrap();
        let imported = ClientSettings::import_json(&exported).unwrap();
        assert_eq!(imported, cfg);

        // Deleting a profile clears active_profile_id AND dangling host override references!
        assert!(cfg.delete_profile("prof-office"));
        assert!(cfg.active_profile_id.is_none());
        assert!(cfg.host_overrides["pl-vm-01"].profile_id.is_none());

        // Legacy TOML backward compatibility aliases ("hardware" -> Vaapi, "moonlight_coexist" -> KdeSafe, "local_office" -> RemoteGame)
        let legacy_toml = r#"
[video]
preset = "fps_competitive"
decoder_mode = "hardware"
cursor_mode = "local_office"

[hotkeys]
profile = "moonlight_coexist"
"#;
        let parsed_legacy: ClientSettings = toml::from_str(legacy_toml).unwrap();
        assert_eq!(parsed_legacy.video.decoder_mode, DecoderPreference::Vaapi);
        assert_eq!(parsed_legacy.video.cursor_mode, CursorMode::RemoteGame);
        assert_eq!(parsed_legacy.hotkeys.profile, HotkeyProfile::KdeSafe);
        assert_eq!(
            parsed_legacy.video.render_backend,
            RenderBackendPreference::Auto
        );
        // Notification floating toast defaults are preserved for legacy TOML files
        assert_eq!(parsed_legacy.notifications.toast_position, "top_right");
        assert_eq!(parsed_legacy.notifications.toast_duration_secs, 5);
        assert_eq!(
            parsed_legacy.notifications.toast_timeout(),
            Some(std::time::Duration::from_secs(5))
        );

        let mut custom_notif = ClientNotificationSettings {
            toast_position: "bottom_right".to_owned(),
            toast_duration_secs: 0,
            ..Default::default()
        };
        assert_eq!(custom_notif.normalized_toast_position(), "bottom_right");
        assert_eq!(custom_notif.toast_timeout(), None);
        custom_notif.toast_duration_secs = 99;
        assert_eq!(
            custom_notif.toast_timeout(),
            Some(std::time::Duration::from_secs(30))
        );
        custom_notif.toast_position = "invalid".to_owned();
        assert_eq!(custom_notif.normalized_toast_position(), "top_right");

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
