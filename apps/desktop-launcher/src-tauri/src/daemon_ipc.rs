//! Thin Tauri IPC bridge to the persistent user-session `prismlink daemon` process.
//!
//! Closing the Tauri GUI window never stops the background user-session daemon,
//! keeping cross-device telemetry, clipboard sync, file share, notifications, and media control alive.

use std::ffi::OsString;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use clap::Parser;
use prismlink_peer_daemon::{
    DEFAULT_PEER_TCP_PORT, DaemonConfig, DaemonIpcClient, DaemonIpcRequest, DaemonIpcResponse,
    PeerDaemon, PeerDaemonOptions, default_daemon_config_path, default_daemon_ipc_path,
};
use prismlink_plugin_core::PerPeerAcl;
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

pub(crate) fn legacy_daemon_data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(base) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(base).join("PrismLink");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("PrismLink");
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
    #[cfg(unix)]
    {
        let uid = unsafe { libc::geteuid() };
        std::env::temp_dir().join(format!("prismlink-{uid}"))
    }
    #[cfg(not(unix))]
    {
        std::env::temp_dir().join("prismlink")
    }
}

pub fn initialize_device_identity() -> Result<(), String> {
    prismlink_peer_daemon::import_legacy_peer_dir(
        &legacy_daemon_data_dir(),
        &prismlink_host_core::default_host_data_dir(),
        &prismlink_client_core::default_client_config_dir(),
    )
}

pub(crate) fn default_device_name() -> String {
    if let Ok(cfg) = DaemonConfig::load_from_path(&default_daemon_config_path())
        && !cfg.device_name.trim().is_empty()
    {
        return cfg.device_name;
    }
    let host_settings_path = prismlink_host_core::default_host_settings_path();
    if let Ok(Some(hs)) =
        prismlink_host_core::PersistedHostSettings::load_or_default(&host_settings_path)
    {
        let trimmed = hs.host_name.trim();
        if !trimmed.is_empty() && trimmed != "PrismLink-Host" {
            return trimmed.to_owned();
        }
    }
    #[cfg(unix)]
    {
        if let Ok(raw) = std::fs::read_to_string("/etc/hostname") {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
        let mut buf = [0u8; 128];
        if unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) } == 0 {
            let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            if let Ok(s) = std::str::from_utf8(&buf[..len]) {
                let trimmed = s.trim().trim_end_matches(".local");
                if !trimmed.is_empty() {
                    return trimmed.to_owned();
                }
            }
        }
    }
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "PrismLink Desktop".to_owned())
}

#[derive(Debug, Parser)]
#[command(
    name = "prismlink daemon",
    about = "PrismLink 2.0 Persistent User-Session Collaboration Daemon"
)]
struct DaemonCli {
    /// Path to `daemon.toml` configuration file.
    #[arg(long)]
    config: Option<PathBuf>,

    /// TCP ALPN listen port (default: 48990 or value from daemon.toml).
    #[arg(long)]
    port: Option<u16>,

    /// Config & paired_devices.toml directory.
    #[arg(long)]
    data_dir: Option<PathBuf>,

    /// Local IPC socket / token file path.
    #[arg(long)]
    ipc_path: Option<PathBuf>,

    /// Display name advertised to peers.
    #[arg(long)]
    name: Option<String>,
}

/// Entrypoint for `prismlink daemon [OPTIONS]` running persistently in the user graphical session
/// with zero GTK/WebKitGTK overhead.
pub fn run_daemon_cli(args: Vec<OsString>) -> Result<(), String> {
    let cli = DaemonCli::try_parse_from(args).map_err(|e| {
        if e.use_stderr() {
            e.to_string()
        } else {
            print!("{e}");
            String::new()
        }
    });
    let cli = match cli {
        Ok(c) => c,
        Err(msg) if msg.is_empty() => return Ok(()),
        Err(msg) => return Err(msg),
    };

    let config_path = cli.config.unwrap_or_else(default_daemon_config_path);
    let file_cfg = DaemonConfig::load_from_path(&config_path).map_err(|e| e.to_string())?;
    let tcp_port = cli.port.unwrap_or(if file_cfg.listen_port == 0 {
        DEFAULT_PEER_TCP_PORT
    } else {
        file_cfg.listen_port
    });
    let data_dir = cli
        .data_dir
        .unwrap_or_else(prismlink_host_core::default_host_data_dir);
    let ipc_path = cli.ipc_path.unwrap_or_else(default_daemon_ipc_path);
    let device_name = cli
        .name
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            let trimmed = file_cfg.device_name.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        })
        .unwrap_or_else(default_device_name);
    let collaboration_enabled = file_cfg.collaboration_enabled;
    let clipboard_enabled = file_cfg.clipboard_enabled;
    let clipboard_in_app_only = file_cfg.clipboard_in_app_only;
    let clipboard_lan_auto_fetch_mb = file_cfg.clipboard_lan_auto_fetch_mb;
    let clipboard_cache_max_bytes = file_cfg.clipboard_cache_max_bytes();
    let file_save_dir = if file_cfg.file_save_dir.trim().is_empty() {
        Some(prismlink_host_core::default_host_files_dir())
    } else {
        Some(PathBuf::from(file_cfg.file_save_dir.trim()))
    };
    let file_rate_limit_mbps = file_cfg.file_rate_limit_mbps;
    let discovery_mdns = file_cfg.discovery_mdns;
    let discovery_tailscale = file_cfg.discovery_tailscale;

    if data_dir == prismlink_host_core::default_host_data_dir() {
        initialize_device_identity()?;
    }

    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .try_init();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| format!("failed to build daemon tokio runtime: {e}"))?;

    #[cfg(target_os = "macos")]
    let res: Result<(), String> = {
        use std::sync::Arc;
        use tokio::signal::unix::{SignalKind, signal};

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_sig = stop_flag.clone();
        let (daemon, ipc_guard, inbox, presence, monitor) = rt.block_on(async move {
            let mut opts = PeerDaemonOptions::for_data_dir(data_dir, device_name);
            // The collaboration daemon never hosts a media pipeline. The separate
            // Host process advertises its own service and is checked independently.
            opts.supports_remote_host = false;
            opts.collaboration_enabled_override = if collaboration_enabled {
                None
            } else {
                Some(false)
            };
            opts.bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), tcp_port);
            opts.config_path = Some(config_path);
            opts.clipboard_enabled = clipboard_enabled;
            opts.clipboard_in_app_only = clipboard_in_app_only;
            opts.clipboard_lan_auto_fetch_mb = clipboard_lan_auto_fetch_mb;
            opts.clipboard_cache_max_bytes = clipboard_cache_max_bytes;
            opts.file_save_dir = file_save_dir;
            opts.file_rate_limit_mbps = file_rate_limit_mbps;
            opts.discovery_mdns = discovery_mdns;
            opts.discovery_tailscale = discovery_tailscale;
            let clipboard = Arc::new(crate::collaboration_clipboard::DesktopClipboard::default());
            opts.clipboard_applier = Some(clipboard.clone());
            opts.url_handler = Some(Arc::new(
                prismlink_peer_daemon::platform_adapters::SystemUrlShareHandler::default(),
            ));
            opts.notification_bridge = Some(Arc::new(
                prismlink_peer_daemon::platform_adapters::DesktopNotificationBridge,
            ));
            opts.media_bridge = Some(Arc::new(
                prismlink_peer_daemon::platform_adapters::DesktopMediaBridge,
            ));
            let (daemon, ipc_guard) = PeerDaemon::start_with_ipc(opts, ipc_path)
                .await
                .map_err(|e| e.to_string())?;
            let inbox = crate::collaboration_inbox::start(&daemon);
            let presence = tokio::spawn(publish_host_availability(Arc::downgrade(&daemon)));
            let monitor = tokio::spawn(clipboard.monitor(daemon.clone()));
            let mut sigterm = signal(SignalKind::terminate())
                .map_err(|e| format!("failed to install SIGTERM handler: {e}"))?;
            tokio::spawn(async move {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = sigterm.recv() => {}
                }
                stop_sig.store(true, Ordering::Release);
            });
            info!(
                device_id = %daemon.device_id(),
                listen_addr = %daemon.listen_addr(),
                "PrismLink 2.0 user-session daemon ready (media plane idle)"
            );
            Ok::<_, String>((daemon, ipc_guard, inbox, presence, monitor))
        })?;

        crate::collaboration_clipboard::pump_until_stopped(&stop_flag);
        monitor.abort();
        inbox.abort();
        presence.abort();
        let cleanup_done = Arc::new(AtomicBool::new(false));
        let cleanup_done_bg = cleanup_done.clone();
        rt.spawn(async move {
            drop(ipc_guard);
            drop(daemon);
            cleanup_done_bg.store(true, Ordering::Release);
        });
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !cleanup_done.load(Ordering::Acquire) && std::time::Instant::now() < deadline {
            crate::collaboration_clipboard::pump_runloop_once(0.01);
        }
        info!("PrismLink 2.0 user-session daemon shutting down cleanly");
        Ok(())
    };

    #[cfg(not(target_os = "macos"))]
    let res: Result<(), String> = rt.block_on(async move {
        let mut opts = PeerDaemonOptions::for_data_dir(data_dir, device_name);
        // The collaboration daemon never hosts a media pipeline. The separate
        // Host process advertises its own service and is checked independently.
        opts.supports_remote_host = false;
        opts.collaboration_enabled_override = if collaboration_enabled {
            None
        } else {
            Some(false)
        };
        opts.bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), tcp_port);
        opts.config_path = Some(config_path);
        opts.clipboard_enabled = clipboard_enabled;
        opts.clipboard_in_app_only = clipboard_in_app_only;
        opts.clipboard_lan_auto_fetch_mb = clipboard_lan_auto_fetch_mb;
        opts.clipboard_cache_max_bytes = clipboard_cache_max_bytes;
        opts.file_save_dir = file_save_dir;
        opts.file_rate_limit_mbps = file_rate_limit_mbps;
        opts.discovery_mdns = discovery_mdns;
        opts.discovery_tailscale = discovery_tailscale;
        let clipboard =
            std::sync::Arc::new(crate::collaboration_clipboard::DesktopClipboard::default());
        opts.clipboard_applier = Some(clipboard.clone());
        opts.url_handler = Some(std::sync::Arc::new(
            prismlink_peer_daemon::platform_adapters::SystemUrlShareHandler::default(),
        ));
        opts.notification_bridge = Some(std::sync::Arc::new(
            prismlink_peer_daemon::platform_adapters::DesktopNotificationBridge,
        ));
        opts.media_bridge = Some(std::sync::Arc::new(
            prismlink_peer_daemon::platform_adapters::DesktopMediaBridge,
        ));
        let (daemon, _ipc_guard) = PeerDaemon::start_with_ipc(opts, ipc_path)
            .await
            .map_err(|e| e.to_string())?;
        let inbox = crate::collaboration_inbox::start(&daemon);
        let presence = tokio::spawn(publish_host_availability(std::sync::Arc::downgrade(
            &daemon,
        )));
        let monitor = tokio::spawn(clipboard.monitor(daemon.clone()));
        info!(
            device_id = %daemon.device_id(),
            listen_addr = %daemon.listen_addr(),
            "PrismLink 2.0 user-session daemon ready (media plane idle)"
        );
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            let mut sigterm = signal(SignalKind::terminate())
                .map_err(|e| format!("failed to install SIGTERM handler: {e}"))?;
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = sigterm.recv() => {}
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
        monitor.abort();
        inbox.abort();
        presence.abort();
        info!("PrismLink 2.0 user-session daemon shutting down cleanly");
        Ok(())
    });
    res
}

async fn publish_host_availability(weak: std::sync::Weak<PeerDaemon>) {
    loop {
        tokio::time::sleep(Duration::from_secs(4)).await;
        let Some(daemon) = weak.upgrade() else { break };
        let status = daemon.status_snapshot();
        if !status.collaboration_enabled || status.connected_peer_count == 0 {
            continue;
        }
        let mut telemetry = daemon.telemetry().local_snapshot();
        telemetry.remote_host_ready = crate::local_host::live_host_session()
            .await
            .is_some_and(|session| session.host_id == status.device_id);
        daemon
            .telemetry()
            .update_local_and_broadcast(daemon.plugin_bus().context(), telemetry, false)
            .await;
    }
}

fn daemon_spawn_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn daemon_config_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DaemonConfigPatch {
    pub listen_port: Option<u16>,
    pub device_name: Option<String>,
    pub collaboration_enabled: Option<bool>,
    pub clipboard_enabled: Option<bool>,
    pub clipboard_hotkey: Option<String>,
    pub clipboard_cache_max_mb: Option<u64>,
    pub clipboard_lan_auto_fetch_mb: Option<u32>,
    pub clipboard_in_app_only: Option<bool>,
    pub file_save_dir: Option<String>,
    pub file_rate_limit_mbps: Option<u32>,
    pub discovery_mdns: Option<bool>,
    pub discovery_tailscale: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DaemonConfigPatchResult {
    pub config: DaemonConfig,
    pub daemon_reloaded: bool,
    pub daemon_reload_error: Option<String>,
    pub hotkey_status: Option<crate::global_shortcut::HotkeyRegistrationStatus>,
}

fn parse_host_port(host: &str, port: u16) -> Result<SocketAddr, String> {
    if port == 0 {
        return Err("ADB port must be between 1 and 65535".into());
    }
    let trimmed = host.trim();
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    let ip: IpAddr = unbracketed
        .parse()
        .map_err(|e| format!("invalid IP address '{host}': {e}"))?;
    if !prismlink_adb_wireless::is_safe_adb_target_ip(ip, false) {
        return Err(format!(
            "refused non-LAN ADB target '{ip}' (only private RFC1918/CGNAT/ULA LAN addresses are allowed)"
        ));
    }
    Ok(SocketAddr::new(ip, port))
}

fn shared_ipc_client() -> &'static DaemonIpcClient {
    static CLIENT: OnceLock<DaemonIpcClient> = OnceLock::new();
    CLIENT.get_or_init(DaemonIpcClient::default_client)
}

/// Long-lived Tauri subscriber that forwards `prismlink daemon` push events (`SubscribeEvents`)
/// to every open WebView (`main` + `clipboard` popup), eliminating idle frontend polling.
pub async fn watch_daemon_events(app: tauri::AppHandle) {
    use tauri::Emitter;
    let mut backoff_ms: u64 = 1000;
    loop {
        match shared_ipc_client().subscribe_events().await {
            Ok(mut stream) => {
                backoff_ms = 1000;
                while let Ok(Some(ev)) = stream.next_event().await {
                    if matches!(ev, prismlink_peer_daemon::DaemonIpcEvent::Heartbeat) {
                        continue;
                    }
                    let _ = app.emit("prismlink:daemon-event", &ev);
                }
            }
            Err(_) => {
                backoff_ms = (backoff_ms * 2).min(5000);
            }
        }
        tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
    }
}

/// Ensure a detached user-session `prismlink daemon` is reachable over local IPC.
async fn daemon_status() -> Result<serde_json::Value, String> {
    let client = shared_ipc_client();
    if let Ok(DaemonIpcResponse::Ok { data }) = client.call(&DaemonIpcRequest::GetStatus).await {
        return Ok(data);
    }

    // Serialize cold-start auto-spawn across concurrent Tauri commands to prevent duplicate daemons.
    let _spawn_guard = daemon_spawn_lock().lock().await;
    if let Ok(DaemonIpcResponse::Ok { data }) = client.call(&DaemonIpcRequest::GetStatus).await {
        return Ok(data);
    }

    if let Ok(exe) = std::env::current_exe() {
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("daemon")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // Detach into its own session so closing Tauri GUI never terminates background sync.
            unsafe {
                cmd.pre_exec(|| {
                    libc::setsid();
                    Ok(())
                });
            }
        }
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            const DETACHED_PROCESS: u32 = 0x0000_0008;
            cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
        }
        if let Err(err) = cmd.spawn() {
            warn!(%err, "failed to auto-spawn background prismlink daemon");
        }
    }

    for _ in 0..25 {
        tokio::time::sleep(Duration::from_millis(80)).await;
        if let Ok(DaemonIpcResponse::Ok { data }) = client.call(&DaemonIpcRequest::GetStatus).await
        {
            return Ok(data);
        }
    }
    Err("background PrismLink user-session daemon is not reachable".into())
}

pub(crate) async fn call_daemon(req: DaemonIpcRequest) -> Result<serde_json::Value, String> {
    // The status poll starts/reconnects the daemon. Never replay a mutation after
    // a failed call: the daemon may already have acted on it.
    let client = shared_ipc_client();
    match client.call(&req).await.map_err(|e| e.to_string())? {
        DaemonIpcResponse::Ok { data } => Ok(data),
        DaemonIpcResponse::Error { message } => Err(message),
    }
}

// Closing a window must never wait on the IPC socket.
static COLLABORATING: AtomicBool = AtomicBool::new(false);

fn update_tray_state(status: &serde_json::Value) {
    COLLABORATING.store(status["collaboration_enabled"] == true, Ordering::Release);
}

pub fn collaboration_active() -> bool {
    COLLABORATING.load(Ordering::Acquire)
}

#[tauri::command]
pub async fn daemon_get_status() -> Result<serde_json::Value, String> {
    let status = daemon_status().await?;
    update_tray_state(&status);
    Ok(status)
}

#[tauri::command]
pub async fn daemon_set_collaboration(enabled: bool) -> Result<serde_json::Value, String> {
    let status = call_daemon(DaemonIpcRequest::SetCollaboration { enabled }).await?;
    update_tray_state(&status);
    Ok(status)
}

#[tauri::command]
pub async fn daemon_connect_peer(
    tcp_addr: String,
    pairing_pin: Option<String>,
    expected_device_id: Option<String>,
) -> Result<serde_json::Value, String> {
    call_daemon(DaemonIpcRequest::ConnectPeer {
        tcp_addr,
        pairing_pin,
        expected_device_id,
    })
    .await
}

fn picked_files()
-> &'static std::sync::Mutex<std::collections::HashMap<PathBuf, std::time::Instant>> {
    static PICKED: OnceLock<
        std::sync::Mutex<std::collections::HashMap<PathBuf, std::time::Instant>>,
    > = OnceLock::new();
    PICKED.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn record_picked_file(path: &std::path::Path) {
    let Ok(canon) = std::fs::canonicalize(path) else {
        return;
    };
    let now = std::time::Instant::now();
    let mut map = picked_files().lock().unwrap();
    map.retain(|_, exp| *exp > now);
    if map.len() >= 64
        && let Some(oldest) = map
            .iter()
            .min_by_key(|(_, exp)| *exp)
            .map(|(k, _)| k.clone())
    {
        map.remove(&oldest);
    }
    map.insert(canon, now + Duration::from_secs(600));
}

pub(crate) fn is_user_picked_file(raw: &str) -> bool {
    let Ok(canon) = std::fs::canonicalize(raw) else {
        return false;
    };
    let now = std::time::Instant::now();
    let mut map = picked_files().lock().unwrap();
    map.retain(|_, exp| *exp > now);
    map.contains_key(&canon)
}

#[tauri::command]
pub async fn daemon_pick_file() -> Result<Option<String>, String> {
    rfd::AsyncFileDialog::new()
        .pick_file()
        .await
        .map(|handle| {
            record_picked_file(handle.path());
            handle
                .path()
                .to_str()
                .map(str::to_owned)
                .ok_or_else(|| "File path is not valid UTF-8".to_string())
        })
        .transpose()
}

#[tauri::command]
pub async fn daemon_list_paired_devices() -> Result<serde_json::Value, String> {
    call_daemon(DaemonIpcRequest::ListPairedDevices).await
}

#[tauri::command]
pub async fn daemon_issue_pin() -> Result<serde_json::Value, String> {
    let mut addresses: Vec<_> = tokio::time::timeout(
        Duration::from_millis(850),
        crate::discovery::collect_local_interface_ips(),
    )
    .await
    .unwrap_or_default()
    .into_iter()
    .filter(|ip| {
        !ip.is_loopback()
            && !ip.is_unspecified()
            && !ip.is_multicast()
            && match ip {
                IpAddr::V4(_) => true,
                IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) != 0xfe80,
            }
    })
    .collect();
    addresses.sort_by_key(|ip| prismlink_net::mdns_ip_sort_key(*ip));
    let mut invitation = call_daemon(DaemonIpcRequest::IssuePairingPin).await?;
    invitation["addresses"] = serde_json::json!(addresses);
    Ok(invitation)
}

#[tauri::command]
pub async fn daemon_update_peer_acl(
    device_id: String,
    acl: PerPeerAcl,
) -> Result<serde_json::Value, String> {
    call_daemon(DaemonIpcRequest::UpdatePeerAcl { device_id, acl }).await
}

#[tauri::command]
pub async fn daemon_revoke_peer(device_id: String) -> Result<serde_json::Value, String> {
    call_daemon(DaemonIpcRequest::RevokePeer { device_id }).await
}

#[tauri::command]
pub async fn daemon_rename_peer(
    device_id: String,
    alias: Option<String>,
) -> Result<serde_json::Value, String> {
    call_daemon(DaemonIpcRequest::RenamePeer { device_id, alias }).await
}

fn sync_host_name_to_disk(name: &str) {
    let trimmed: String = name.trim().chars().take(48).collect();
    if trimmed.is_empty() {
        return;
    }
    let path = prismlink_host_core::default_host_settings_path();
    let mut settings = prismlink_host_core::PersistedHostSettings::load_or_default(&path)
        .ok()
        .flatten()
        .unwrap_or_default();
    if settings.host_name != trimmed {
        settings.host_name = trimmed;
        let _ = settings.save_atomic(&path);
    }
}

#[tauri::command]
pub async fn daemon_set_local_device_name(name: String) -> Result<serde_json::Value, String> {
    let _cfg_guard = daemon_config_lock().lock().await;
    let trimmed = name.trim().to_owned();
    let res = call_daemon(DaemonIpcRequest::SetLocalDeviceName {
        name: trimmed.clone(),
    })
    .await?;
    if !trimmed.is_empty() {
        sync_host_name_to_disk(&trimmed);
        // Best-effort live sync to running local host admin API so UI & mDNS stay unified.
        let _ = crate::local_host::local_admin_request(
            "PATCH".to_owned(),
            "/admin/api/settings".to_owned(),
            Some(serde_json::json!({ "host_name": trimmed }).to_string()),
        )
        .await;
    }
    Ok(res)
}

#[tauri::command]
pub async fn daemon_reconnect_all() -> Result<serde_json::Value, String> {
    call_daemon(DaemonIpcRequest::ReconnectAll).await
}

#[tauri::command]
pub async fn daemon_get_config() -> Result<DaemonConfig, String> {
    DaemonConfig::load_from_path(&default_daemon_config_path()).map_err(|e| e.to_string())
}

fn patch_daemon_config_file(
    path: &std::path::Path,
    patch: &DaemonConfigPatch,
) -> Result<DaemonConfig, String> {
    let _file_lock = DaemonConfig::lock_for_path(path).map_err(|e| e.to_string())?;
    let mut cfg = if path.try_exists().map_err(|e| e.to_string())? {
        // Never overwrite an existing corrupt/unreadable daemon.toml with defaults.
        DaemonConfig::load_from_path(path).map_err(|e| e.to_string())?
    } else {
        DaemonConfig::default()
    };

    if let Some(v) = patch.listen_port {
        cfg.listen_port = v;
    }
    if let Some(ref v) = patch.device_name {
        cfg.device_name = v.clone();
    }
    if let Some(v) = patch.collaboration_enabled {
        cfg.collaboration_enabled = v;
    }
    if let Some(v) = patch.clipboard_enabled {
        cfg.clipboard_enabled = v;
    }
    if let Some(ref v) = patch.clipboard_hotkey {
        cfg.clipboard_hotkey = v.clone();
    }
    if let Some(v) = patch.clipboard_cache_max_mb {
        cfg.clipboard_cache_max_mb = v;
    }
    if let Some(v) = patch.clipboard_lan_auto_fetch_mb {
        cfg.clipboard_lan_auto_fetch_mb = v;
    }
    if let Some(v) = patch.clipboard_in_app_only {
        cfg.clipboard_in_app_only = v;
    }
    if let Some(ref v) = patch.file_save_dir {
        cfg.file_save_dir = v.clone();
    }
    if let Some(v) = patch.file_rate_limit_mbps {
        cfg.file_rate_limit_mbps = v;
    }
    if let Some(v) = patch.discovery_mdns {
        cfg.discovery_mdns = v;
    }
    if let Some(v) = patch.discovery_tailscale {
        cfg.discovery_tailscale = v;
    }

    let normalized = cfg.normalized();
    normalized.validate()?;
    normalized.save_to_path(path).map_err(|e| e.to_string())?;
    Ok(normalized)
}

#[tauri::command]
pub async fn daemon_patch_config(
    app: tauri::AppHandle,
    patch: DaemonConfigPatch,
) -> Result<DaemonConfigPatchResult, String> {
    let _cfg_guard = daemon_config_lock().lock().await;
    let path = default_daemon_config_path();
    let hotkey_changed = patch.clipboard_hotkey.is_some();
    let name_changed = patch.device_name.is_some();
    let normalized = patch_daemon_config_file(&path, &patch)?;

    let hotkey_status = if hotkey_changed {
        crate::global_shortcut::register_clipboard_hotkey(app, normalized.clipboard_hotkey.clone());
        Some(crate::global_shortcut::hotkey_status())
    } else {
        None
    };

    let (daemon_reloaded, daemon_reload_error) =
        match call_daemon(DaemonIpcRequest::ReloadConfig).await {
            Ok(_) => (true, None),
            Err(err) => (false, Some(err)),
        };

    if name_changed && !normalized.device_name.is_empty() {
        sync_host_name_to_disk(&normalized.device_name);
        let _ = call_daemon(DaemonIpcRequest::SetLocalDeviceName {
            name: normalized.device_name.clone(),
        })
        .await;
        let _ = crate::local_host::local_admin_request(
            "PATCH".to_owned(),
            "/admin/api/settings".to_owned(),
            Some(serde_json::json!({ "host_name": normalized.device_name }).to_string()),
        )
        .await;
    }

    Ok(DaemonConfigPatchResult {
        config: normalized,
        daemon_reloaded,
        daemon_reload_error,
        hotkey_status,
    })
}

#[tauri::command]
pub async fn daemon_update_config(
    app: tauri::AppHandle,
    config: DaemonConfig,
) -> Result<DaemonConfig, String> {
    let _cfg_guard = daemon_config_lock().lock().await;
    let path = default_daemon_config_path();
    let (normalized, name_changed) = {
        let _file_lock = DaemonConfig::lock_for_path(&path).map_err(|e| e.to_string())?;
        let prev = if path.try_exists().map_err(|e| e.to_string())? {
            Some(DaemonConfig::load_from_path(&path).map_err(|e| e.to_string())?)
        } else {
            None
        };
        let normalized = config.normalized();
        normalized.validate()?;
        normalized.save_to_path(&path).map_err(|e| e.to_string())?;
        let name_changed = prev
            .as_ref()
            .is_none_or(|p| p.device_name != normalized.device_name);
        (normalized, name_changed)
    };
    crate::global_shortcut::register_clipboard_hotkey(app, normalized.clipboard_hotkey.clone());
    let _ = call_daemon(DaemonIpcRequest::ReloadConfig).await;
    if name_changed && !normalized.device_name.is_empty() {
        sync_host_name_to_disk(&normalized.device_name);
        let _ = call_daemon(DaemonIpcRequest::SetLocalDeviceName {
            name: normalized.device_name.clone(),
        })
        .await;
        let _ = crate::local_host::local_admin_request(
            "PATCH".to_owned(),
            "/admin/api/settings".to_owned(),
            Some(serde_json::json!({ "host_name": normalized.device_name }).to_string()),
        )
        .await;
    }
    Ok(normalized)
}

#[tauri::command]
pub async fn daemon_ring_peer(
    device_id: String,
    duration_secs: Option<u32>,
    stop: Option<bool>,
) -> Result<serde_json::Value, String> {
    call_daemon(DaemonIpcRequest::RingPeer {
        device_id,
        duration_secs: duration_secs.unwrap_or(10),
        stop: stop.unwrap_or(false),
    })
    .await
}

#[tauri::command]
pub async fn daemon_list_pending_approvals() -> Result<serde_json::Value, String> {
    let mut approvals = call_daemon(DaemonIpcRequest::ListPendingApprovals).await?;
    // JavaScript numbers cannot represent all u64 request IDs.
    if let Some(rows) = approvals.as_array_mut() {
        for row in rows {
            if let Some(id) = row["request_id"].as_u64() {
                row["request_id"] = serde_json::Value::String(id.to_string());
            }
        }
    }
    Ok(approvals)
}

#[tauri::command]
pub async fn daemon_resolve_media_approval(
    request_id: String,
    approved: bool,
) -> Result<serde_json::Value, String> {
    call_daemon(DaemonIpcRequest::ResolveMediaApproval {
        request_id: request_id.parse().map_err(|_| "Invalid request ID")?,
        approved,
    })
    .await
}

#[tauri::command]
pub async fn daemon_plugin_action(
    plugin_id: String,
    action: String,
    params: serde_json::Value,
) -> Result<serde_json::Value, String> {
    if plugin_id == "core.fileshare" && action == "send_file" {
        let raw_path = params["path"].as_str().unwrap_or_default();
        if raw_path.is_empty() || !is_user_picked_file(raw_path) {
            return Err("file must be chosen via the native file picker".into());
        }
    }
    call_daemon(DaemonIpcRequest::PluginAction {
        plugin_id,
        action,
        params,
    })
    .await
}

pub(crate) fn parse_lan_adb_host_port(host: &str, port: u16) -> Result<SocketAddr, String> {
    parse_host_port(host, port)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patch_daemon_config_preserves_unrelated_fields_and_rejects_corrupt_toml() {
        let dir = std::env::temp_dir().join(format!(
            "prismlink-daemon-patch-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("daemon.toml");

        let initial = DaemonConfig {
            device_name: "Studio-Renamed-By-CLI".into(),
            clipboard_enabled: false,
            ..DaemonConfig::default()
        };
        initial.save_to_path(&path).unwrap();

        // Saving only clipboard_hotkey must preserve device_name and clipboard_enabled.
        let patched = patch_daemon_config_file(
            &path,
            &DaemonConfigPatch {
                clipboard_hotkey: Some("Ctrl+Alt+V".into()),
                ..DaemonConfigPatch::default()
            },
        )
        .expect("field-level hotkey patch succeeds");
        assert_eq!(patched.device_name, "Studio-Renamed-By-CLI");
        assert!(!patched.clipboard_enabled);
        assert_eq!(patched.clipboard_hotkey, "Ctrl+Alt+V");

        let reloaded = DaemonConfig::load_from_path(&path).unwrap();
        assert_eq!(reloaded.device_name, "Studio-Renamed-By-CLI");
        assert_eq!(reloaded.clipboard_hotkey, "Ctrl+Alt+V");

        // Corrupt daemon.toml must fail explicitly and remain untouched on disk.
        let corrupt = "device_name = [broken toml\n";
        std::fs::write(&path, corrupt).unwrap();
        let err = patch_daemon_config_file(
            &path,
            &DaemonConfigPatch {
                clipboard_hotkey: Some("Ctrl+Shift+V".into()),
                ..DaemonConfigPatch::default()
            },
        )
        .expect_err("corrupt daemon.toml must not be overwritten");
        assert!(!err.is_empty());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), corrupt);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
