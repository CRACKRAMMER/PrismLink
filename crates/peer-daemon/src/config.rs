//! Persistent configuration (`daemon.toml`) for the PrismLink user-session collaboration daemon.

use std::path::{Path, PathBuf};

use prismlink_plugin_core::atomic_write_secret_file;
use serde::{Deserialize, Serialize};

use crate::{DEFAULT_PEER_TCP_PORT, DaemonError};

pub fn default_clipboard_hotkey() -> String {
    #[cfg(target_os = "macos")]
    {
        "Cmd+Shift+V".to_owned()
    }
    #[cfg(not(target_os = "macos"))]
    {
        "Ctrl+Alt+V".to_owned()
    }
}

fn default_listen_port() -> u16 {
    DEFAULT_PEER_TCP_PORT
}

fn default_true() -> bool {
    true
}

fn default_clipboard_cache_max_mb() -> u64 {
    150
}

fn default_clipboard_lan_auto_fetch_mb() -> u32 {
    4
}

fn default_file_rate_limit_mbps() -> u32 {
    50
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DaemonConfig {
    #[serde(default = "default_listen_port")]
    pub listen_port: u16,
    #[serde(default)]
    pub device_name: String,
    #[serde(default = "default_true")]
    pub collaboration_enabled: bool,
    #[serde(default = "default_true")]
    pub clipboard_enabled: bool,
    #[serde(default = "default_clipboard_hotkey")]
    pub clipboard_hotkey: String,
    #[serde(default = "default_clipboard_cache_max_mb")]
    pub clipboard_cache_max_mb: u64,
    #[serde(default = "default_clipboard_lan_auto_fetch_mb")]
    pub clipboard_lan_auto_fetch_mb: u32,
    #[serde(default)]
    pub clipboard_in_app_only: bool,
    #[serde(default)]
    pub file_save_dir: String,
    #[serde(default = "default_file_rate_limit_mbps")]
    pub file_rate_limit_mbps: u32,
    #[serde(default = "default_true")]
    pub discovery_mdns: bool,
    #[serde(default = "default_true")]
    pub discovery_tailscale: bool,
}

impl Default for DaemonConfig {
    fn default() -> Self {
        Self {
            listen_port: default_listen_port(),
            device_name: String::new(),
            collaboration_enabled: true,
            clipboard_enabled: true,
            clipboard_hotkey: default_clipboard_hotkey(),
            clipboard_cache_max_mb: default_clipboard_cache_max_mb(),
            clipboard_lan_auto_fetch_mb: default_clipboard_lan_auto_fetch_mb(),
            clipboard_in_app_only: false,
            file_save_dir: String::new(),
            file_rate_limit_mbps: default_file_rate_limit_mbps(),
            discovery_mdns: true,
            discovery_tailscale: true,
        }
    }
}

impl DaemonConfig {
    pub fn normalized(mut self) -> Self {
        if self.listen_port == 0 {
            self.listen_port = DEFAULT_PEER_TCP_PORT;
        }
        self.device_name = self
            .device_name
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect();
        self.clipboard_hotkey = self.clipboard_hotkey.trim().to_owned();
        if self.clipboard_hotkey.is_empty() {
            self.clipboard_hotkey = default_clipboard_hotkey();
        }
        self.clipboard_cache_max_mb = self.clipboard_cache_max_mb.clamp(16, 2048);
        self.clipboard_lan_auto_fetch_mb = self.clipboard_lan_auto_fetch_mb.min(64);
        self.file_rate_limit_mbps = self.file_rate_limit_mbps.min(1000);
        self.file_save_dir = self.file_save_dir.trim().to_owned();
        self
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.listen_port == 0 {
            return Err("listen_port must be between 1 and 65535".into());
        }
        if self.device_name.chars().any(|c| c.is_control()) {
            return Err("device_name cannot contain control characters".into());
        }
        if self.device_name.chars().count() > 64 {
            return Err("device_name exceeds 64 characters".into());
        }
        if !(16..=2048).contains(&self.clipboard_cache_max_mb) {
            return Err("clipboard_cache_max_mb must be between 16 and 2048".into());
        }
        if self.clipboard_lan_auto_fetch_mb > 64 {
            return Err("clipboard_lan_auto_fetch_mb must be between 0 and 64".into());
        }
        if self.file_rate_limit_mbps > 1000 {
            return Err("file_rate_limit_mbps must be between 0 and 1000".into());
        }
        if self.clipboard_hotkey.trim().is_empty() {
            return Err("clipboard_hotkey cannot be empty".into());
        }
        validate_clipboard_hotkey_spec(&self.clipboard_hotkey)?;
        if !self.file_save_dir.trim().is_empty() {
            validate_safe_save_dir(Path::new(self.file_save_dir.trim()))?;
        }
        Ok(())
    }

    pub fn lock_for_path(path: &Path) -> Result<std::fs::File, DaemonError> {
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        prismlink_plugin_core::acl::lock_named_file(dir, ".daemon.toml.lock")
            .map_err(DaemonError::Plugin)
    }

    pub fn load_from_path(path: &Path) -> Result<Self, DaemonError> {
        match std::fs::read_to_string(path) {
            Ok(raw) => {
                let parsed: Self = toml::from_str(&raw)
                    .map_err(|e| DaemonError::Ipc(format!("invalid daemon.toml: {e}")))?;
                Ok(parsed.normalized())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(DaemonError::Io(e)),
        }
    }

    pub fn save_to_path(&self, path: &Path) -> Result<(), DaemonError> {
        let normalized = self.clone().normalized();
        let body = toml::to_string_pretty(&normalized)
            .map_err(|e| DaemonError::Ipc(format!("serialize daemon.toml failed: {e}")))?;
        atomic_write_secret_file(path, body.as_bytes()).map_err(DaemonError::Plugin)
    }

    pub fn render_commented_template(&self) -> String {
        let cfg = self.clone().normalized();
        let name = toml::Value::String(cfg.device_name).to_string();
        let hotkey = toml::Value::String(cfg.clipboard_hotkey).to_string();
        let save_dir = toml::Value::String(cfg.file_save_dir).to_string();
        format!(
            concat!(
                "# PrismLink persistent collaboration daemon configuration (daemon.toml)\n",
                "# 协同后台守护进程配置文件\n\n",
                "# Single-port TLS 1.3 ALPN listener (default 48990)\n",
                "listen_port = {listen_port}\n\n",
                "# Local collaboration display name; leave empty to use host.toml or system hostname\n",
                "device_name = {name}\n\n",
                "# Enable always-on collaboration control plane on startup\n",
                "collaboration_enabled = {collab}\n\n",
                "# Enable unified local + cross-device clipboard history and sync (default true)\n",
                "clipboard_enabled = {clip}\n",
                "# Global hotkey to toggle standalone clipboard popup (e.g. Ctrl+Alt+V / Cmd+Shift+V)\n",
                "clipboard_hotkey = {hotkey}\n",
                "# Local image LRU disk cache limit in MiB (16..=2048)\n",
                "clipboard_cache_max_mb = {cache_mb}\n",
                "# Auto-fetch LAN image threshold in MiB (0..=64)\n",
                "clipboard_lan_auto_fetch_mb = {lan_mb}\n",
                "# Keep synced clipboard entries in-app only without writing OS clipboard\n",
                "clipboard_in_app_only = {in_app}\n\n",
                "# Destination directory for received files; empty uses ~/Downloads/PrismLink-Received\n",
                "file_save_dir = {save_dir}\n",
                "# File transfer bandwidth cap in Mbps (0 = unlimited, max 1000)\n",
                "file_rate_limit_mbps = {rate}\n\n",
                "# Background peer IP discovery sources\n",
                "discovery_mdns = {mdns}\n",
                "discovery_tailscale = {ts}\n",
            ),
            listen_port = cfg.listen_port,
            name = name,
            collab = cfg.collaboration_enabled,
            clip = cfg.clipboard_enabled,
            hotkey = hotkey,
            cache_mb = cfg.clipboard_cache_max_mb,
            lan_mb = cfg.clipboard_lan_auto_fetch_mb,
            in_app = cfg.clipboard_in_app_only,
            save_dir = save_dir,
            rate = cfg.file_rate_limit_mbps,
            mdns = cfg.discovery_mdns,
            ts = cfg.discovery_tailscale,
        )
    }

    pub fn clipboard_cache_max_bytes(&self) -> u64 {
        self.clipboard_cache_max_mb
            .clamp(16, 2048)
            .saturating_mul(1024 * 1024)
    }
}

/// Default config directory co-located with `host.toml` and `client.toml`.
pub fn default_config_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(dir) = std::env::var_os("APPDATA")
            && !dir.is_empty()
        {
            return PathBuf::from(dir).join("PrismLink");
        }
        std::env::temp_dir().join("PrismLink")
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("PrismLink");
        }
        std::env::temp_dir().join("PrismLink")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME")
            && !dir.is_empty()
        {
            return PathBuf::from(dir).join("prismlink");
        }
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home).join(".config").join("prismlink");
        }
        let uid = unsafe { libc::geteuid() };
        std::env::temp_dir().join(format!("prismlink-{uid}"))
    }
}

fn validate_clipboard_hotkey_spec(spec: &str) -> Result<(), String> {
    let mut has_mod = false;
    let mut key_count = 0usize;
    for raw in spec.split('+').map(str::trim).filter(|s| !s.is_empty()) {
        match raw.to_ascii_uppercase().as_str() {
            "CTRL" | "CONTROL" | "ALT" | "OPTION" | "OPT" | "SHIFT" | "CMD" | "COMMAND"
            | "SUPER" | "META" | "WIN" | "LOGO" => has_mod = true,
            _ => key_count += 1,
        }
    }
    if !has_mod || key_count != 1 {
        return Err(format!(
            "invalid clipboard_hotkey '{spec}': must combine at least one modifier (Ctrl/Alt/Shift/Cmd) with exactly one key"
        ));
    }
    Ok(())
}

fn validate_safe_save_dir(path: &Path) -> Result<(), String> {
    use std::path::Component;
    let comps: Vec<String> = path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str().map(|v| v.to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    if comps
        .iter()
        .any(|c| matches!(c.as_str(), ".ssh" | ".gnupg" | ".aws" | ".kube" | ".docker"))
        || comps.windows(2).any(|w| {
            matches!(
                (w[0].as_str(), w[1].as_str()),
                (".config", "prismlink")
                    | (".config", "autostart")
                    | ("library", "launchagents")
                    | ("application support", "prismlink")
            )
        })
    {
        return Err(format!(
            "refusing sensitive directory '{}' for file_save_dir",
            path.display()
        ));
    }
    Ok(())
}

pub fn default_daemon_config_path() -> PathBuf {
    default_config_dir().join("daemon.toml")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_config_template_roundtrips_and_validates() {
        let cfg = DaemonConfig {
            device_name: "My Workstation".into(),
            file_rate_limit_mbps: 80,
            ..Default::default()
        };
        let rendered = cfg.render_commented_template();
        let parsed: DaemonConfig = toml::from_str(&rendered).unwrap();
        assert_eq!(parsed, cfg);
        assert!(parsed.validate().is_ok());
    }

    #[test]
    fn daemon_config_normalizes_and_rejects_out_of_range() {
        let bad = DaemonConfig {
            clipboard_cache_max_mb: 4,
            ..Default::default()
        };
        assert!(bad.validate().is_err());
        let norm = bad.normalized();
        assert_eq!(norm.clipboard_cache_max_mb, 16);
        assert!(norm.validate().is_ok());
    }
}
