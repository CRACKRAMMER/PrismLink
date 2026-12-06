use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;

use prismlink_net::{DEFAULT_TCP_PORT, DEFAULT_UDP_PORT};
use serde::{Deserialize, Serialize};

/// Linux Wayland capture/input backend selection override (default: `Auto`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum WaylandBackendMode {
    #[default]
    Auto,
    Kde,
    Gnome,
    Wlroots,
    Portal,
}

/// Host daemon configuration passed from `prismlink-host` CLI to `platform::run_host(config)`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostConfig {
    pub host_name: String,
    pub bind_ip: IpAddr,
    pub tcp_port: u16,
    pub udp_port: u16,
    /// When false (default), peers belonging to the same Tailscale user (non-shared) auto-pair via LocalAPI `WhoIs`.
    /// Set true to enforce 6-digit PIN even on the same Tailscale account.
    pub require_pin_always: bool,
    /// Path to persistent Ed25519 identity & `authorized_clients.toml` directory.
    pub data_dir: PathBuf,
    /// Enable LAN mDNS advertisement (`_prismlink._tcp.local.`).
    pub enable_mdns: bool,
    /// Enable built-in `str0m` WebRTC gateway (Phase 4).
    pub enable_webrtc_gateway: bool,
    /// HTTP/HTTPS port for the embedded Lite Web UI & `str0m` WebRTC signaling (default: 48991).
    #[serde(default = "default_web_port")]
    pub web_port: u16,
    /// Optional PEM TLS certificate for HTTPS WebRTC portal (e.g. `tailscale cert <host>.ts.net`).
    #[serde(default)]
    pub web_tls_cert: Option<PathBuf>,
    /// Optional PEM TLS private key matching `web_tls_cert`.
    #[serde(default)]
    pub web_tls_key: Option<PathBuf>,
    /// Enable local-only `/admin` management HTTP server bound strictly to `127.0.0.1` (default: true).
    #[serde(default = "default_true")]
    pub enable_admin_http: bool,
    /// Loopback port for the local-only `/admin` console (default: 48992).
    #[serde(default = "default_admin_port")]
    pub admin_port: u16,
    /// Enable native desktop system tray icon when a graphical session is available (default: true).
    #[serde(default = "default_true")]
    pub enable_tray: bool,
    /// Optional override path for persisted `~/.config/prismlink/host.toml`.
    #[serde(default)]
    pub settings_path: Option<PathBuf>,
    /// Optional override path for `0600` local admin session descriptor (`admin_session.json`).
    #[serde(default)]
    pub admin_session_path: Option<PathBuf>,
    /// Wayland backend route override for Linux Host (`--wayland-backend=auto|kde|portal`).
    pub wayland_backend: WaylandBackendMode,
    /// Use synthetic test-pattern encoder instead of desktop capture (for CI / headless tests).
    pub test_pattern: bool,
    /// Issue a 6-digit pairing PIN immediately on startup and print it + QR payload to logs.
    pub issue_pin_on_start: bool,
    /// Linux system-level SDDM greeter daemon mode (`--system-greeter`: DRM/KMS + `/dev/uinput` + `logind` handover).
    #[serde(default)]
    pub system_greeter: bool,
}

pub const DEFAULT_WEB_PORT: u16 = 48991;
pub const DEFAULT_ADMIN_PORT: u16 = 48992;

fn default_web_port() -> u16 {
    DEFAULT_WEB_PORT
}

fn default_admin_port() -> u16 {
    DEFAULT_ADMIN_PORT
}

fn default_true() -> bool {
    true
}

impl Default for HostConfig {
    fn default() -> Self {
        Self {
            host_name: "PrismLink-Host".to_owned(),
            bind_ip: IpAddr::V4(Ipv4Addr::UNSPECIFIED),
            tcp_port: DEFAULT_TCP_PORT,
            udp_port: DEFAULT_UDP_PORT,
            require_pin_always: false,
            data_dir: crate::default_host_data_dir(),
            enable_mdns: true,
            enable_webrtc_gateway: false,
            web_port: DEFAULT_WEB_PORT,
            web_tls_cert: None,
            web_tls_key: None,
            enable_admin_http: true,
            admin_port: DEFAULT_ADMIN_PORT,
            enable_tray: true,
            settings_path: None,
            admin_session_path: None,
            wayland_backend: WaylandBackendMode::Auto,
            test_pattern: false,
            issue_pin_on_start: false,
            system_greeter: false,
        }
    }
}

impl HostConfig {
    pub fn tcp_bind_addr(&self) -> SocketAddr {
        SocketAddr::new(self.bind_ip, self.tcp_port)
    }

    pub fn udp_bind_addr(&self) -> SocketAddr {
        SocketAddr::new(self.bind_ip, self.udp_port)
    }

    pub fn web_bind_addr(&self) -> SocketAddr {
        SocketAddr::new(self.bind_ip, self.web_port)
    }

    /// Strictly loopback (`127.0.0.1:<admin_port>`) — never exposed on external interfaces.
    pub fn admin_bind_addr(&self) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), self.admin_port)
    }

    pub fn authorized_clients_path(&self) -> PathBuf {
        self.data_dir.join("authorized_clients.toml")
    }

    pub fn identity_key_path(&self) -> PathBuf {
        self.data_dir.join("host_identity.key")
    }
}
