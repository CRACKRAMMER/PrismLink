use std::net::IpAddr;
use std::path::PathBuf;

use clap::{Parser, ValueEnum};
use prismlink_host_core::{
    DEFAULT_ADMIN_PORT, DEFAULT_WEB_PORT, HostConfig, PersistedHostSettings, WaylandBackendMode,
    default_host_settings_path,
};
use prismlink_net::{DEFAULT_TCP_PORT, DEFAULT_UDP_PORT};
use tracing_subscriber::EnvFilter;

#[cfg(target_os = "linux")]
use prismlink_host_linux as platform;
#[cfg(target_os = "macos")]
use prismlink_host_macos as platform;
#[cfg(target_os = "windows")]
use prismlink_host_windows as platform;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum WaylandBackendArg {
    Auto,
    Kde,
    Gnome,
    Portal,
}

impl From<WaylandBackendArg> for WaylandBackendMode {
    fn from(v: WaylandBackendArg) -> Self {
        match v {
            WaylandBackendArg::Auto => Self::Auto,
            WaylandBackendArg::Kde => Self::Kde,
            WaylandBackendArg::Gnome => Self::Gnome,
            WaylandBackendArg::Portal => Self::Portal,
        }
    }
}

#[derive(Debug, Parser)]
#[command(
    name = "prismlink-host",
    about = "PrismLink ultra-low-latency streaming host daemon"
)]
struct HostCli {
    #[arg(long)]
    name: Option<String>,

    #[arg(long)]
    bind: Option<IpAddr>,

    #[arg(long)]
    tcp_port: Option<u16>,

    #[arg(long)]
    udp_port: Option<u16>,

    /// Always require a 6-digit pairing PIN even for peers on the same Tailscale user account.
    #[arg(long, default_value_t = false)]
    require_pin_always: bool,

    #[arg(long, default_value = ".prismlink-host")]
    data_dir: PathBuf,

    #[arg(long, default_value_t = false)]
    disable_mdns: bool,

    /// Enable built-in `str0m` WebRTC gateway + embedded Lite Web client.
    #[arg(long, default_value_t = false)]
    enable_web: bool,

    /// HTTP/HTTPS port for the built-in Lite Web UI & WebRTC signaling (default: 48991).
    #[arg(long)]
    web_port: Option<u16>,

    /// Optional PEM TLS certificate for HTTPS WebRTC portal (e.g. `tailscale cert <host>.ts.net`).
    #[arg(long)]
    tls_cert: Option<PathBuf>,

    /// Optional PEM TLS private key matching `--tls-cert`.
    #[arg(long)]
    tls_key: Option<PathBuf>,

    /// Disable the local-only `127.0.0.1:48992` `/admin` management server.
    #[arg(long, default_value_t = false)]
    no_admin: bool,

    /// Loopback port for the local-only `/admin` console (default: 48992).
    #[arg(long)]
    admin_port: Option<u16>,

    /// Disable the desktop system tray icon (for headless servers / CI).
    #[arg(long, default_value_t = false)]
    no_tray: bool,

    /// Linux Wayland backend selection (`auto`, `kde`, `gnome`, or `portal`).
    #[arg(long, value_enum)]
    wayland_backend: Option<WaylandBackendArg>,

    /// Use synthetic test-pattern video source instead of live desktop capture.
    #[arg(long, default_value_t = false)]
    test_pattern: bool,

    /// Issue a 6-digit 60s pairing PIN immediately on startup.
    #[arg(long, default_value_t = false)]
    issue_pin: bool,
}

/// Intentionally synchronous `fn main` (NO `#[tokio::main]`):
/// main-thread ownership is delegated directly to `platform::run_host(config)` so macOS AppKit /
/// ScreenCaptureKit, Windows Service / Win32 message pumps, and Linux Wayland backends retain
/// full control over the OS main thread.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let cli = HostCli::parse();
    let settings_path = default_host_settings_path();
    let persisted = PersistedHostSettings::load_or_default(&settings_path)
        .ok()
        .flatten()
        .unwrap_or_default();

    let persisted_bind: IpAddr = persisted
        .bind_ip
        .parse()
        .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED));
    let persisted_wayland = match persisted.wayland_backend.as_str() {
        "kde" => WaylandBackendMode::Kde,
        "gnome" => WaylandBackendMode::Gnome,
        "portal" => WaylandBackendMode::Portal,
        _ => WaylandBackendMode::Auto,
    };

    let config = HostConfig {
        host_name: cli.name.unwrap_or(persisted.host_name),
        bind_ip: cli.bind.unwrap_or(persisted_bind),
        tcp_port: cli.tcp_port.unwrap_or(if persisted.tcp_port == 0 {
            DEFAULT_TCP_PORT
        } else {
            persisted.tcp_port
        }),
        udp_port: cli.udp_port.unwrap_or(if persisted.udp_port == 0 {
            DEFAULT_UDP_PORT
        } else {
            persisted.udp_port
        }),
        require_pin_always: cli.require_pin_always || persisted.require_pin_always,
        data_dir: cli.data_dir,
        enable_mdns: !cli.disable_mdns && persisted.enable_mdns,
        enable_webrtc_gateway: cli.enable_web || persisted.enable_webrtc_gateway,
        web_port: cli.web_port.unwrap_or(if persisted.web_port == 0 {
            DEFAULT_WEB_PORT
        } else {
            persisted.web_port
        }),
        web_tls_cert: cli
            .tls_cert
            .or_else(|| persisted.web_tls_cert.map(PathBuf::from)),
        web_tls_key: cli
            .tls_key
            .or_else(|| persisted.web_tls_key.map(PathBuf::from)),
        enable_admin_http: !cli.no_admin,
        admin_port: cli.admin_port.unwrap_or(if persisted.admin_port == 0 {
            DEFAULT_ADMIN_PORT
        } else {
            persisted.admin_port
        }),
        enable_tray: !cli.no_tray,
        settings_path: Some(settings_path),
        admin_session_path: None,
        wayland_backend: cli
            .wayland_backend
            .map(Into::into)
            .unwrap_or(persisted_wayland),
        test_pattern: cli.test_pattern,
        issue_pin_on_start: cli.issue_pin,
    };

    platform::run_host(config)?;
    Ok(())
}
