use std::path::{Path, PathBuf};

use prismlink_media_common::{ForcedEncoder, SwEncoderPreset, SwEncoderTuning, SwRateControl};
use prismlink_net::{DEFAULT_TCP_PORT, DEFAULT_UDP_PORT};
use serde::{Deserialize, Serialize};

use crate::{DEFAULT_ADMIN_PORT, DEFAULT_WEB_PORT, HostConfig, HostError, atomic_write_secret};

/// Custom managed application entry with optional Prep / Undo lifecycle commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostAppConfig {
    pub id: String,
    pub name: String,
    pub launch_cmd: Option<String>,
    pub prep_cmd: Option<String>,
    pub undo_cmd: Option<String>,
    pub working_dir: Option<String>,
}

impl Default for HostAppConfig {
    fn default() -> Self {
        Self {
            id: "desktop".to_owned(),
            name: "Desktop".to_owned(),
            launch_cmd: None,
            prep_cmd: None,
            undo_cmd: None,
            working_dir: None,
        }
    }
}

/// Persisted user-editable Host settings stored at `~/.config/prismlink/host.toml`.
/// Every field carries `#[serde(default)]` for 100% backward compatibility with older configs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PersistedHostSettings {
    // --- General & Ops ---
    pub host_name: String,
    /// `"zh-CN"` | `"en"`
    pub ui_language: String,
    /// `"error"` | `"warn"` | `"info"` | `"debug"`
    pub log_level: String,
    pub autostart_enabled: bool,
    pub start_minimized_tray: bool,

    // --- Ports & Network (zero hardcoding; `/admin` always binds 127.0.0.1!) ---
    pub bind_ip: String,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub web_port: u16,
    pub admin_port: u16,
    pub enable_mdns: bool,
    pub enable_tailscale_discovery: bool,
    /// Optional self-hosted `prismlink-relay` server address (`host:port`) for off-LAN NAT traversal & relay.
    #[serde(default)]
    pub relay_server: Option<String>,
    /// Optional pre-shared HMAC key for `prismlink-relay` anti-abuse auth (always redacted from API JSON).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_key: Option<String>,
    pub require_pin_always: bool,
    /// Optional fixed unattended access password stored strictly as an Argon2id PHC hash
    /// (NEVER plaintext). Always redacted from exported JSON and `/admin/api/overview`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unattended_password_hash: Option<String>,
    /// Require explicit Host-side approval before admitting remote sessions (default: false).
    pub require_session_approval: bool,
    /// When `require_session_approval` is true, skip the prompt for already-paired trusted devices.
    pub skip_approval_for_paired: bool,
    /// When false (safe default), Tailscale `WhoIs` auto-trust is evaluated dynamically per session
    /// without persisting to `authorized_clients.toml`, so Tailscale revocation takes immediate effect.
    pub persist_tailscale_whois_trust: bool,
    /// Explicit Host opt-in for remote Lock/Sleep/Restart/Shutdown commands (safe default: false).
    pub allow_remote_power: bool,
    pub enable_webrtc_gateway: bool,
    pub web_tls_cert: Option<String>,
    pub web_tls_key: Option<String>,
    /// Global bitrate ceiling in kbps (default: 150_000, max 200_000).
    pub max_bitrate_kbps: u32,
    /// `"auto"` | `"manual"`
    pub fec_mode: String,
    /// Minimum RS-FEC parity percentage when `fec_mode == "manual"` (`0..=50`).
    pub fec_min_parity_percent: u32,
    /// `"auto"` | `"lan"` | `"tailscale_p2p"` | `"tailscale_derp"`
    pub link_profile_override: String,
    /// Optional explicit UDP payload MTU ceiling override (e.g., 1180 or 1420).
    pub mtu_override: Option<u16>,

    // --- Capture, Encoder & Privacy ---
    /// `"auto"` | `"kde"` | `"gnome"` | `"portal"`
    pub wayland_backend: String,
    pub selected_display_id: u32,
    pub virtual_display_enabled: bool,
    pub virtual_display_width: u32,
    pub virtual_display_height: u32,
    pub virtual_display_refresh_hz: u32,
    pub virtual_display_hdr: bool,
    pub forced_encoder: ForcedEncoder,
    pub sw_preset: SwEncoderPreset,
    /// `0` = automatic low-latency slice threads.
    pub sw_threads: u32,
    pub sw_rate_control: SwRateControl,
    pub sw_crf: u32,
    pub sw_vbv_ms: u32,
    pub hw_low_latency: bool,
    pub static_frame_downclock: bool,
    pub lock_on_disconnect: bool,
    /// Opt-in automatic lock-screen unlock when an already-paired, non-view-only trusted device connects
    /// (requires Linux Polkit rule `50-prismlink-unlock.rules`; safe default: false).
    pub auto_unlock_on_connect: bool,
    pub privacy_black_screen: bool,
    /// Optional second layer of Linux privacy mode: grab physical `/dev/input/event*` via `EVIOCGRAB`
    /// while a remote session is active (default: false; gracefully degrades without `input` access).
    pub privacy_lock_physical_input: bool,

    // --- Audio, Peripherals & Collaboration ---
    /// Maximum simultaneous connected clients (native + WebRTC), clamped `1..=16` (default: 8).
    pub max_concurrent_sessions: u32,
    /// Multi-client control arbitration mode:
    /// - `"exclusive"` (default): single active controller; other clients observe or request handoff.
    /// - `"shared"`: all non-view-only clients control keyboard/mouse/voice simultaneously.
    pub control_mode: String,
    /// Maximum concurrent independent GPU video encoder profiles (`1..=4`, default: 3).
    /// Clients sharing identical `(display_id, width, height, fps, codec, chroma, color_space)`
    /// always deduplicate onto 1 encoder; distinct profiles allocate independent encoder slots up
    /// to this ceiling and fall back to the closest existing slot if exceeded.
    pub max_video_streams: u32,
    /// Allow observer clients to request control handoff from the active controller (default: true).
    pub allow_control_handoff: bool,
    /// When the active controller disconnects in exclusive mode, automatically promote the earliest
    /// eligible observer instead of leaving control vacant (default: true).
    pub auto_promote_observer_on_disconnect: bool,
    pub preferred_audio_device: Option<String>,
    pub mute_host_on_connect: bool,
    pub virtual_mic_enabled: bool,
    pub virtual_camera_enabled: bool,
    pub allow_keyboard_mouse: bool,
    pub allow_gamepad: bool,
    /// `"xbox360"` | `"dualsense"`
    pub gamepad_emulation: String,
    pub clipboard_enabled: bool,
    /// `"bidirectional"` | `"client_to_host"` | `"host_to_client"`
    pub clipboard_direction: String,
    pub clipboard_max_mb: u32,
    pub file_transfer_enabled: bool,
    pub file_save_dir: String,
    pub file_max_mb: u32,
    pub file_rate_limit_mbps: u32,
    /// Enable RustDesk-grade remote file browser over `ChannelId::FileTransfer` (default: true).
    pub file_browser_enabled: bool,
    /// Root directory confining all remote file browser operations (default: `$HOME` when `None`).
    pub file_browser_root: Option<String>,
    /// Explicit Host opt-in for remote file deletion via the file browser (safe default: false).
    pub allow_file_browser_delete: bool,

    // --- Desktop Event Notifications ---
    pub notifications_enabled: bool,
    pub notify_on_connect: bool,
    pub notify_on_disconnect: bool,
    pub notify_on_chat: bool,
    pub notify_on_file_transfer: bool,

    // --- Managed Apps & Lifecycle Hooks (local-only `/admin` editable!) ---
    pub global_prep_cmd: Option<String>,
    pub global_undo_cmd: Option<String>,
    pub apps: Vec<HostAppConfig>,
}

impl Default for PersistedHostSettings {
    fn default() -> Self {
        Self {
            host_name: default_system_host_name(),
            ui_language: "system".to_owned(),
            log_level: "info".to_owned(),
            autostart_enabled: false,
            start_minimized_tray: true,
            bind_ip: "0.0.0.0".to_owned(),
            tcp_port: DEFAULT_TCP_PORT,
            udp_port: DEFAULT_UDP_PORT,
            web_port: DEFAULT_WEB_PORT,
            admin_port: DEFAULT_ADMIN_PORT,
            enable_mdns: true,
            enable_tailscale_discovery: true,
            relay_server: None,
            relay_key: None,
            require_pin_always: false,
            unattended_password_hash: None,
            require_session_approval: false,
            skip_approval_for_paired: true,
            persist_tailscale_whois_trust: false,
            allow_remote_power: false,
            enable_webrtc_gateway: false,
            web_tls_cert: None,
            web_tls_key: None,
            max_bitrate_kbps: 150_000,
            fec_mode: "auto".to_owned(),
            fec_min_parity_percent: 10,
            link_profile_override: "auto".to_owned(),
            mtu_override: None,
            wayland_backend: "auto".to_owned(),
            selected_display_id: 0,
            virtual_display_enabled: false,
            virtual_display_width: 2560,
            virtual_display_height: 1440,
            virtual_display_refresh_hz: 120,
            virtual_display_hdr: false,
            forced_encoder: ForcedEncoder::Auto,
            sw_preset: SwEncoderPreset::Ultrafast,
            sw_threads: 0,
            sw_rate_control: SwRateControl::Cbr,
            sw_crf: 23,
            sw_vbv_ms: 40,
            hw_low_latency: true,
            static_frame_downclock: true,
            lock_on_disconnect: false,
            auto_unlock_on_connect: false,
            privacy_black_screen: false,
            privacy_lock_physical_input: false,
            max_concurrent_sessions: 8,
            control_mode: "exclusive".to_owned(),
            max_video_streams: 3,
            allow_control_handoff: true,
            auto_promote_observer_on_disconnect: true,
            preferred_audio_device: None,
            mute_host_on_connect: false,
            virtual_mic_enabled: true,
            virtual_camera_enabled: true,
            allow_keyboard_mouse: true,
            allow_gamepad: true,
            gamepad_emulation: "dualsense".to_owned(),
            clipboard_enabled: true,
            clipboard_direction: "bidirectional".to_owned(),
            clipboard_max_mb: 16,
            file_transfer_enabled: true,
            file_save_dir: default_host_files_dir().to_string_lossy().into_owned(),
            file_max_mb: 2048,
            file_rate_limit_mbps: 25,
            file_browser_enabled: true,
            file_browser_root: None,
            allow_file_browser_delete: false,
            notifications_enabled: true,
            notify_on_connect: true,
            notify_on_disconnect: true,
            notify_on_chat: true,
            notify_on_file_transfer: true,
            global_prep_cmd: None,
            global_undo_cmd: None,
            apps: vec![HostAppConfig::default()],
        }
    }
}

impl PersistedHostSettings {
    pub fn from_host_config(cfg: &HostConfig) -> Self {
        Self {
            host_name: cfg.host_name.clone(),
            bind_ip: cfg.bind_ip.to_string(),
            tcp_port: cfg.tcp_port,
            udp_port: cfg.udp_port,
            web_port: cfg.web_port,
            admin_port: cfg.admin_port,
            enable_mdns: cfg.enable_mdns,
            require_pin_always: cfg.require_pin_always,
            enable_webrtc_gateway: cfg.enable_webrtc_gateway,
            web_tls_cert: cfg
                .web_tls_cert
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            web_tls_key: cfg
                .web_tls_key
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
            ..Self::default()
        }
    }

    pub fn sw_encoder_tuning(&self) -> SwEncoderTuning {
        SwEncoderTuning {
            forced_encoder: self.forced_encoder,
            preset: self.sw_preset,
            threads: self.sw_threads,
            rate_control: self.sw_rate_control,
            crf: self.sw_crf.clamp(18, 35),
            vbv_ms: self.sw_vbv_ms.clamp(16, 500),
            hw_low_latency: self.hw_low_latency,
            static_frame_downclock: self.static_frame_downclock,
        }
    }

    pub fn load_or_default(path: &Path) -> Result<Option<Self>, HostError> {
        if !path.exists() {
            return Ok(None);
        }
        let raw = std::fs::read_to_string(path)?;
        let mut parsed: Self = toml::from_str(&raw)
            .map_err(|e| HostError::Config(format!("invalid host settings toml: {e}")))?;
        if parsed.apps.is_empty() {
            parsed.apps.push(HostAppConfig::default());
        }
        Ok(Some(parsed))
    }

    pub fn save_atomic(&self, path: &Path) -> Result<(), HostError> {
        let serialized = toml::to_string_pretty(self)
            .map_err(|e| HostError::Config(format!("serialize host settings: {e}")))?;
        atomic_write_secret(path, serialized.as_bytes())
    }

    /// Return a redacted clone safe for JSON export & `/admin/api/overview` (never leaks secrets).
    pub fn redacted(&self) -> Self {
        let mut c = self.clone();
        c.unattended_password_hash = None;
        c.relay_key = None;
        c
    }

    pub fn export_json(&self) -> Result<String, HostError> {
        serde_json::to_string_pretty(&self.redacted())
            .map_err(|e| HostError::Config(format!("export host json: {e}")))
    }

    pub fn import_json(raw: &str) -> Result<Self, HostError> {
        let mut parsed: Self = serde_json::from_str(raw)
            .map_err(|e| HostError::Config(format!("import host json: {e}")))?;
        if parsed.apps.is_empty() {
            parsed.apps.push(HostAppConfig::default());
        }
        Ok(parsed)
    }
}

/// Local `0600` admin session metadata consumed by Desktop Launcher's Rust backend proxy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdminSessionStateFile {
    pub port: u16,
    pub pid: u32,
    pub host_id: String,
    pub bearer_token: String,
}

impl AdminSessionStateFile {
    pub fn write_secure(&self, path: &Path) -> Result<(), HostError> {
        let json = serde_json::to_vec_pretty(self)
            .map_err(|e| HostError::Config(format!("serialize admin_session.json: {e}")))?;
        atomic_write_secret(path, &json)
    }

    pub fn read_from(path: &Path) -> Result<Self, HostError> {
        let raw = std::fs::read_to_string(path)?;
        serde_json::from_str(&raw)
            .map_err(|e| HostError::Config(format!("parse admin_session.json: {e}")))
    }
}

pub fn default_host_data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(local).join("PrismLink").join("host");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("PrismLink")
                .join("host");
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("prismlink").join("host");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("prismlink")
            .join("host");
    }
    PathBuf::from(".prismlink-host")
}

pub fn default_host_settings_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return PathBuf::from(appdata).join("PrismLink").join("host.toml");
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("prismlink").join("host.toml");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".config")
            .join("prismlink")
            .join("host.toml");
    }
    PathBuf::from(".prismlink-host").join("host.toml")
}

pub fn default_admin_session_path() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(local)
                .join("PrismLink")
                .join("admin_session.json");
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_STATE_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg)
            .join("prismlink")
            .join("admin_session.json");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("prismlink")
            .join("admin_session.json");
    }
    PathBuf::from(".prismlink-host").join("admin_session.json")
}

pub fn default_audit_log_path() -> PathBuf {
    default_admin_session_path()
        .parent()
        .unwrap_or_else(|| Path::new(".prismlink-host"))
        .join("audit_log.jsonl")
}

pub fn default_host_files_dir() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join("Downloads")
            .join("PrismLink-Received");
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            return PathBuf::from(profile)
                .join("Downloads")
                .join("PrismLink-Received");
        }
    }
    std::env::temp_dir().join("prismlink-received")
}

pub fn default_system_host_name() -> String {
    if let Ok(raw) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    if let Ok(name) = std::env::var("HOSTNAME").or_else(|_| std::env::var("COMPUTERNAME")) {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    "PrismLink-Host".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_settings_atomic_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "prismlink-host-settings-test-{}",
            std::process::id()
        ));
        let path = dir.join("host.toml");
        let s = PersistedHostSettings {
            host_name: "客厅工作站".into(),
            tcp_port: 49101,
            udp_port: 49102,
            web_port: 49103,
            admin_port: 49104,
            require_pin_always: true,
            enable_webrtc_gateway: true,
            forced_encoder: ForcedEncoder::SwX264,
            sw_preset: SwEncoderPreset::Superfast,
            sw_rate_control: SwRateControl::Crf,
            sw_crf: 21,
            lock_on_disconnect: true,
            file_rate_limit_mbps: 40,
            global_prep_cmd: Some("echo prep".into()),
            global_undo_cmd: Some("echo undo".into()),
            ..PersistedHostSettings::default()
        };
        s.save_atomic(&path).unwrap();
        let loaded = PersistedHostSettings::load_or_default(&path)
            .unwrap()
            .unwrap();
        assert_eq!(loaded, s);
        let json = loaded.export_json().unwrap();
        assert_eq!(PersistedHostSettings::import_json(&json).unwrap(), s);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
