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

use prismlink_peer_daemon::{
    DEFAULT_PEER_TCP_PORT, DaemonIpcClient, DaemonIpcRequest, DaemonIpcResponse, PeerDaemon,
    PeerDaemonOptions, default_daemon_ipc_path,
};
use prismlink_plugin_core::PerPeerAcl;
use tracing::{info, warn};

fn legacy_daemon_data_dir() -> PathBuf {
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

fn default_device_name() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "PrismLink Desktop".to_owned())
}

/// Entrypoint for `prismlink daemon [OPTIONS]` running persistently in the user graphical session
/// with zero GTK/WebKitGTK overhead.
pub fn run_daemon_cli(args: Vec<OsString>) -> Result<(), String> {
    let mut tcp_port = DEFAULT_PEER_TCP_PORT;
    let mut data_dir = prismlink_host_core::default_host_data_dir();
    let mut ipc_path = default_daemon_ipc_path();
    let mut device_name = default_device_name();

    let mut i = 1usize;
    while i < args.len() {
        let arg = args[i].to_string_lossy();
        match arg.as_ref() {
            "--help" | "-h" => {
                println!(
                    "PrismLink 2.0 Persistent User-Session Peer Daemon\n\
                     \n\
                     USAGE: prismlink daemon [OPTIONS]\n\
                     \n\
                     OPTIONS:\n\
                       --port <PORT>          TCP ALPN listen port (default: {DEFAULT_PEER_TCP_PORT})\n\
                       --data-dir <DIR>       Config & paired_devices.toml directory\n\
                       --ipc-path <PATH>      Local IPC socket / token file path\n\
                       --name <NAME>          Display name advertised to peers"
                );
                return Ok(());
            }
            "--port" if i + 1 < args.len() => {
                tcp_port = args[i + 1]
                    .to_string_lossy()
                    .parse::<u16>()
                    .map_err(|e| format!("invalid --port: {e}"))?;
                i += 2;
            }
            "--data-dir" if i + 1 < args.len() => {
                data_dir = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--ipc-path" if i + 1 < args.len() => {
                ipc_path = PathBuf::from(&args[i + 1]);
                i += 2;
            }
            "--name" if i + 1 < args.len() => {
                device_name = args[i + 1].to_string_lossy().into_owned();
                i += 2;
            }
            _ => {
                i += 1;
            }
        }
    }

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
    {
        use std::sync::Arc;
        use tokio::signal::unix::{SignalKind, signal};

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_sig = stop_flag.clone();
        let (daemon, ipc_guard, inbox, presence, monitor) = rt.block_on(async move {
            let mut opts = PeerDaemonOptions::for_data_dir(data_dir, device_name);
            // The collaboration daemon never hosts a media pipeline. The separate
            // Host process advertises its own service and is checked independently.
            opts.supports_remote_host = false;
            opts.bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), tcp_port);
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
        return Ok(());
    }

    #[cfg(not(target_os = "macos"))]
    rt.block_on(async move {
        let mut opts = PeerDaemonOptions::for_data_dir(data_dir, device_name);
        // The collaboration daemon never hosts a media pipeline. The separate
        // Host process advertises its own service and is checked independently.
        opts.supports_remote_host = false;
        opts.bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), tcp_port);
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
    })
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

/// Ensure a detached user-session `prismlink daemon` is reachable over local IPC.
async fn daemon_status() -> Result<serde_json::Value, String> {
    let client = DaemonIpcClient::default_client();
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

async fn call_daemon(req: DaemonIpcRequest) -> Result<serde_json::Value, String> {
    // The status poll starts/reconnects the daemon. Never replay a mutation after
    // a failed call: the daemon may already have acted on it.
    let client = DaemonIpcClient::default_client();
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
    addresses.sort_by_key(|ip| (ip.is_ipv6(), *ip));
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

/// Discover Android Wireless Debugging endpoints on the local LAN (`_adb-tls-pairing._tcp` &
/// `_adb-tls-connect._tcp`) using zero external `platform-tools` binaries.
#[tauri::command]
pub async fn adb_discover_wireless(timeout_ms: Option<u64>) -> Result<serde_json::Value, String> {
    let dur = Duration::from_millis(timeout_ms.unwrap_or(1500).clamp(250, 8_000));
    tokio::task::spawn_blocking(move || {
        // Disallow loopback mDNS responses on Desktop so LAN attackers cannot spoof 127.0.0.1.
        let pairing = prismlink_adb_wireless::discover_adb_services_filtered(
            prismlink_adb_wireless::MDNS_ADB_TLS_PAIRING,
            dur,
            false,
        )
        .map_err(|e| e.to_string())?;
        let connect = prismlink_adb_wireless::discover_adb_services_filtered(
            prismlink_adb_wireless::MDNS_ADB_TLS_CONNECT,
            dur,
            false,
        )
        .map_err(|e| e.to_string())?;
        Ok::<_, String>(serde_json::json!({
            "pairing": pairing,
            "connect": connect,
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Pair with an Android device's Wireless Debugging pairing port from Desktop PrismLink.
#[tauri::command]
pub async fn adb_pair_wireless(
    host: String,
    port: u16,
    pairing_code: String,
) -> Result<serde_json::Value, String> {
    let addr =
        parse_host_port(&host, port).map_err(|e| format!("invalid ADB pairing address: {e}"))?;
    let key_path = legacy_daemon_data_dir().join("adb_identity_rsa.pem");
    let kp = tokio::task::spawn_blocking(move || {
        prismlink_adb_wireless::AdbRsaKeypair::load_or_create(&key_path).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;
    let outcome = prismlink_adb_wireless::pair_wireless_adb(
        addr,
        pairing_code.trim(),
        &kp,
        &format!("prismlink@{}", default_device_name()),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({ "peer_device_guid": outcome.peer_device_guid }))
}

/// One-click LAN activation of Android `privileged-daemon` over Wireless ADB TLS (`_adb-tls-connect._tcp`).
#[tauri::command]
pub async fn adb_activate_android_host(
    host: String,
    port: u16,
    apk_path: Option<String>,
    package_name: Option<String>,
    binder_token: String,
) -> Result<serde_json::Value, String> {
    let _ = apk_path; // Never trust caller-supplied APK paths; always resolve via `pm path` on device.
    let addr =
        parse_host_port(&host, port).map_err(|e| format!("invalid ADB connect address: {e}"))?;
    let pkg = package_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("com.crackrammer.prismlink");
    if pkg != "com.crackrammer.prismlink" {
        return Err("unsupported package_name: only com.crackrammer.prismlink is permitted".into());
    }
    let key_path = legacy_daemon_data_dir().join("adb_identity_rsa.pem");
    let kp = tokio::task::spawn_blocking(move || {
        prismlink_adb_wireless::AdbRsaKeypair::load_or_create(&key_path).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;
    let resolved_apk = prismlink_adb_wireless::resolve_prismlink_apk_path_over_adb(addr, &kp)
        .await
        .map_err(|e| e.to_string())?;
    let launch_cmd = prismlink_adb_wireless::build_privileged_daemon_launch_cmd(
        &resolved_apk,
        pkg,
        &binder_token,
    )
    .map_err(|e| e.to_string())?;
    let stdout = prismlink_adb_wireless::run_wireless_adb_shell(addr, &kp, &launch_cmd)
        .await
        .map_err(|e| e.to_string())?;
    Ok(serde_json::json!({ "output": stdout, "apk_path": resolved_apk }))
}

/// Optional Desktop USB wired fallback detection (uses host-installed `adb` binary if available).
#[tauri::command]
pub async fn adb_detect_usb_devices() -> Result<Vec<String>, String> {
    tokio::task::spawn_blocking(prismlink_adb_wireless::detect_external_adb_usb_devices)
        .await
        .map_err(|e| e.to_string())
}
