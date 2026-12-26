//! Cross-platform user-session local IPC Server & Client (`prismlink daemon` ↔ thin Tauri GUI).
//!
//! - Unix (Linux `systemd --user` / macOS `LaunchAgent`): `0600` Unix domain socket in
//!   `$XDG_RUNTIME_DIR/prismlink-daemon.sock` (or `~/.cache/prismlink/daemon.sock`).
//! - Windows (user-mode background process): localhost TCP listener authenticated via a `0600`
//!   session token file.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use prismlink_plugin_core::{DeviceTelemetrySnapshot, PairedDeviceRecord, PerPeerAcl};
use prismlink_protocol::DeviceId;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::{DaemonError, PendingMediaApprovalSnapshot};

// Artwork for multiple players and bridged PNG clipboard writes (up to 8 MiB -> ~10.7 MiB base64)
// are strictly bounded on UID-authenticated local IPC.
const MAX_IPC_RESPONSE_BYTES: usize = 12 * 1024 * 1024;
const MAX_IPC_LINE_BYTES: usize = 12 * 1024 * 1024;
const IPC_IO_TIMEOUT: Duration = Duration::from_secs(10);

async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
    read_timeout: Duration,
) -> Result<Option<String>, DaemonError> {
    let mut out = Vec::new();
    loop {
        let buf = tokio::time::timeout(read_timeout, reader.fill_buf())
            .await
            .map_err(|_| DaemonError::Ipc("IPC read timed out".into()))??;
        if buf.is_empty() {
            if out.is_empty() {
                return Ok(None);
            }
            break;
        }
        if let Some(nl_pos) = buf.iter().position(|&b| b == b'\n') {
            if out.len().saturating_add(nl_pos) > max_bytes {
                return Err(DaemonError::Ipc(format!(
                    "IPC line exceeded {max_bytes}-byte cap"
                )));
            }
            out.extend_from_slice(&buf[..nl_pos]);
            reader.consume(nl_pos + 1);
            break;
        } else {
            let len = buf.len();
            if out.len().saturating_add(len) > max_bytes {
                return Err(DaemonError::Ipc(format!(
                    "IPC line exceeded {max_bytes}-byte cap"
                )));
            }
            out.extend_from_slice(buf);
            reader.consume(len);
        }
    }
    if out.last() == Some(&b'\r') {
        out.pop();
    }
    String::from_utf8(out)
        .map(Some)
        .map_err(|e| DaemonError::Ipc(format!("IPC line is not valid UTF-8: {e}")))
}

#[cfg(not(unix))]
fn constant_time_eq_str(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Default user-session IPC endpoint path.
pub fn default_daemon_ipc_path() -> PathBuf {
    #[cfg(unix)]
    {
        if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR")
            && !dir.is_empty()
        {
            return PathBuf::from(dir).join("prismlink-daemon.sock");
        }
        if let Some(home) = std::env::var_os("HOME")
            && !home.is_empty()
        {
            return PathBuf::from(home)
                .join(".cache")
                .join("prismlink")
                .join("daemon.sock");
        }
        let uid = unsafe { libc::geteuid() };
        std::env::temp_dir()
            .join(format!("prismlink-{uid}"))
            .join("daemon.sock")
    }
    #[cfg(not(unix))]
    {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join("PrismLink").join("daemon-ipc.json")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum DaemonIpcRequest {
    GetStatus,
    ConnectPeer {
        tcp_addr: String,
        pairing_pin: Option<String>,
        expected_device_id: Option<String>,
    },
    SetCollaboration {
        enabled: bool,
    },
    ListPairedDevices,
    IssuePairingPin,
    UpdatePeerAcl {
        device_id: String,
        acl: PerPeerAcl,
    },
    RevokePeer {
        device_id: String,
    },
    RenamePeer {
        device_id: String,
        alias: Option<String>,
    },
    SetLocalDeviceName {
        name: String,
    },
    /// Hot-reload `daemon.toml` (clipboard, file save dir/rate, discovery, device name).
    ReloadConfig,
    /// Open a streaming NDJSON subscription pushing `DaemonIpcEvent` notifications.
    SubscribeEvents,
    ReconnectAll,
    RingPeer {
        device_id: String,
        duration_secs: u32,
        stop: bool,
    },
    ListPendingApprovals,
    ResolveMediaApproval {
        request_id: u64,
        approved: bool,
    },
    /// Extensible RPC envelope for M2/M3/M4 plugin commands (clipboard, fileshare, notification, media, adb).
    PluginAction {
        plugin_id: String,
        action: String,
        params: serde_json::Value,
    },
}

impl DaemonIpcRequest {
    fn is_idempotent_read(&self) -> bool {
        matches!(
            self,
            Self::GetStatus
                | Self::ListPairedDevices
                | Self::ListPendingApprovals
                | Self::ReloadConfig
                | Self::ReconnectAll
        ) || matches!(
            self,
            Self::PluginAction { action, .. }
                if matches!(action.as_str(), "list" | "read_current" | "received" | "pending_files")
        )
    }

    fn response_timeout(&self) -> Duration {
        match self {
            Self::PluginAction {
                plugin_id, action, ..
            } if plugin_id == "core.fileshare" && action == "send_file" => {
                Duration::from_secs(24 * 3600)
            }
            Self::PluginAction {
                plugin_id, action, ..
            } if plugin_id == "core.clipboard"
                && matches!(action.as_str(), "fetch_blob" | "apply_item") =>
            {
                Duration::from_secs(45)
            }
            Self::ConnectPeer { .. } => Duration::from_secs(40),
            _ => IPC_IO_TIMEOUT,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonStatusSnapshot {
    #[serde(default)]
    pub pairing_generation: Option<String>,
    pub collaboration_enabled: bool,
    #[serde(default)]
    pub clipboard_epoch: Option<u64>,
    pub device_id: String,
    pub device_name: String,
    pub listen_addr: String,
    pub connected_peer_count: usize,
    pub active_media_sessions: usize,
    pub media_sessions_constructed_total: u64,
    pub supported_plugins: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PairedDeviceWithStatus {
    pub record: PairedDeviceRecord,
    pub connected: bool,
    pub via_relay: bool,
    pub telemetry: Option<DeviceTelemetrySnapshot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_dial_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum DaemonIpcEvent {
    PeersChanged,
    ClipboardChanged,
    InboxChanged,
    MediaChanged,
    NotificationChanged,
    PairingGenerationChanged,
    ConfigReloaded,
    HostAvailabilityChanged,
    Heartbeat,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum DaemonIpcResponse {
    Ok { data: serde_json::Value },
    Error { message: String },
}

#[async_trait::async_trait]
pub trait DaemonIpcHandler: Send + Sync {
    async fn handle(&self, req: DaemonIpcRequest) -> DaemonIpcResponse;
    fn subscribe_events(&self) -> Option<tokio::sync::broadcast::Receiver<DaemonIpcEvent>> {
        None
    }
}

async fn run_event_stream_writer<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    mut rx: tokio::sync::broadcast::Receiver<DaemonIpcEvent>,
) {
    let ack = serde_json::to_string(&DaemonIpcResponse::Ok {
        data: serde_json::json!({ "subscribed": true }),
    })
    .unwrap_or_else(|_| "{\"status\":\"ok\",\"data\":{\"subscribed\":true}}".to_owned());
    let mut ack_line = ack;
    ack_line.push('\n');
    if tokio::time::timeout(IPC_IO_TIMEOUT, writer.write_all(ack_line.as_bytes()))
        .await
        .is_err()
        || writer.flush().await.is_err()
    {
        return;
    }
    loop {
        let ev = match tokio::time::timeout(Duration::from_secs(30), rx.recv()).await {
            Ok(Ok(ev)) => ev,
            Ok(Err(tokio::sync::broadcast::error::RecvError::Lagged(_))) => {
                // Coalesce burst overflows into a PeersChanged + ClipboardChanged nudge.
                DaemonIpcEvent::PeersChanged
            }
            Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => break,
            Err(_) => DaemonIpcEvent::Heartbeat,
        };
        let Ok(mut line) = serde_json::to_string(&ev) else {
            continue;
        };
        line.push('\n');
        if tokio::time::timeout(IPC_IO_TIMEOUT, writer.write_all(line.as_bytes()))
            .await
            .is_err()
            || writer.flush().await.is_err()
        {
            break;
        }
    }
}

/// Handle returned when the local IPC listener starts.
pub struct LocalIpcHandle {
    pub path: PathBuf,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for LocalIpcHandle {
    fn drop(&mut self) {
        self.task.abort();
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Start the user-session local IPC server on `path`.
#[cfg(unix)]
pub async fn start_local_ipc_server(
    path: PathBuf,
    handler: Arc<dyn DaemonIpcHandler>,
) -> Result<LocalIpcHandle, DaemonError> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use tokio::net::UnixListener;

    let expected_uid = unsafe { libc::geteuid() };
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        let parent_meta = std::fs::symlink_metadata(parent)?;
        if parent_meta.file_type().is_symlink() || !parent_meta.is_dir() {
            return Err(DaemonError::Ipc(
                "IPC parent path is a symlink or not a directory".into(),
            ));
        }
        if parent_meta.uid() != expected_uid {
            return Err(DaemonError::Ipc(
                "IPC parent directory is not owned by the current user".into(),
            ));
        }
        if (parent_meta.mode() & 0o077) != 0 {
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700)).map_err(
                |e| DaemonError::Ipc(format!("failed tightening IPC parent dir to 0700: {e}")),
            )?;
        }
    }

    // Bind to a randomized temp path inside the 0700 parent, tighten to 0600, then atomically rename
    let mut rnd = [0u8; 4];
    rand::rngs::OsRng.fill_bytes(&mut rnd);
    let tmp_name = format!(".pl-ipc-{:08x}.sock", u32::from_be_bytes(rnd));
    let tmp_path = path.with_file_name(tmp_name);
    let listener = UnixListener::bind(&tmp_path)?;
    if let Err(e) = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600))
        .and_then(|()| std::fs::rename(&tmp_path, &path))
    {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(DaemonError::Io(e));
    }

    let task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            // Verify connecting peer UID matches daemon effective UID via OS peer credentials
            let peer_uid_ok = stream
                .peer_cred()
                .map(|cred| cred.uid() == expected_uid)
                .unwrap_or(false);
            if !peer_uid_ok {
                continue;
            }
            let h = Arc::clone(&handler);
            tokio::spawn(async move {
                let (reader, mut writer) = stream.into_split();
                let mut buf_reader = BufReader::new(reader);
                while let Ok(Some(line)) = read_bounded_line(
                    &mut buf_reader,
                    MAX_IPC_LINE_BYTES,
                    Duration::from_secs(120),
                )
                .await
                {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let req = match serde_json::from_str::<DaemonIpcRequest>(trimmed) {
                        Ok(req) => req,
                        Err(e) => {
                            let resp = DaemonIpcResponse::Error {
                                message: format!("invalid IPC request: {e}"),
                            };
                            if let Ok(mut out) = serde_json::to_string(&resp) {
                                out.push('\n');
                                if tokio::time::timeout(
                                    IPC_IO_TIMEOUT,
                                    writer.write_all(out.as_bytes()),
                                )
                                .await
                                .is_err()
                                {
                                    break;
                                }
                                let _ = writer.flush().await;
                            }
                            continue;
                        }
                    };
                    if matches!(req, DaemonIpcRequest::SubscribeEvents) {
                        if let Some(rx) = h.subscribe_events() {
                            run_event_stream_writer(&mut writer, rx).await;
                            break;
                        }
                        let resp = DaemonIpcResponse::Error {
                            message: "event subscription unsupported".into(),
                        };
                        if let Ok(mut out) = serde_json::to_string(&resp) {
                            out.push('\n');
                            let _ = writer.write_all(out.as_bytes()).await;
                            let _ = writer.flush().await;
                        }
                        break;
                    }
                    let resp = h.handle(req).await;
                    if let Ok(mut out) = serde_json::to_string(&resp) {
                        out.push('\n');
                        if tokio::time::timeout(IPC_IO_TIMEOUT, writer.write_all(out.as_bytes()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                        let _ = writer.flush().await;
                    }
                }
            });
        }
    });

    Ok(LocalIpcHandle { path, task })
}

#[cfg(not(unix))]
pub async fn start_local_ipc_server(
    path: PathBuf,
    handler: Arc<dyn DaemonIpcHandler>,
) -> Result<LocalIpcHandle, DaemonError> {
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let mut token_bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut token_bytes);
    let token = prismlink_plugin_core::hex_encode_32(&token_bytes);
    let meta = serde_json::json!({ "addr": addr.to_string(), "token": token });
    prismlink_plugin_core::atomic_write_secret_file(&path, meta.to_string().as_bytes())?;

    let expected_token = token;
    let task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let h = Arc::clone(&handler);
            let tok = expected_token.clone();
            tokio::spawn(async move {
                let (reader, mut writer) = stream.into_split();
                let mut buf_reader = BufReader::new(reader);
                let Ok(Some(auth_line)) =
                    read_bounded_line(&mut buf_reader, 512, IPC_IO_TIMEOUT).await
                else {
                    return;
                };
                if !constant_time_eq_str(auth_line.trim(), &tok) {
                    return;
                }
                while let Ok(Some(line)) = read_bounded_line(
                    &mut buf_reader,
                    MAX_IPC_LINE_BYTES,
                    Duration::from_secs(120),
                )
                .await
                {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let req = match serde_json::from_str::<DaemonIpcRequest>(trimmed) {
                        Ok(req) => req,
                        Err(e) => {
                            let resp = DaemonIpcResponse::Error {
                                message: format!("invalid IPC request: {e}"),
                            };
                            if let Ok(mut out) = serde_json::to_string(&resp) {
                                out.push('\n');
                                if tokio::time::timeout(
                                    IPC_IO_TIMEOUT,
                                    writer.write_all(out.as_bytes()),
                                )
                                .await
                                .is_err()
                                {
                                    break;
                                }
                                let _ = writer.flush().await;
                            }
                            continue;
                        }
                    };
                    if matches!(req, DaemonIpcRequest::SubscribeEvents) {
                        if let Some(rx) = h.subscribe_events() {
                            run_event_stream_writer(&mut writer, rx).await;
                            break;
                        }
                        let resp = DaemonIpcResponse::Error {
                            message: "event subscription unsupported".into(),
                        };
                        if let Ok(mut out) = serde_json::to_string(&resp) {
                            out.push('\n');
                            let _ = writer.write_all(out.as_bytes()).await;
                            let _ = writer.flush().await;
                        }
                        break;
                    }
                    let resp = h.handle(req).await;
                    if let Ok(mut out) = serde_json::to_string(&resp) {
                        out.push('\n');
                        if tokio::time::timeout(IPC_IO_TIMEOUT, writer.write_all(out.as_bytes()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                        let _ = writer.flush().await;
                    }
                }
            });
        }
    });

    Ok(LocalIpcHandle { path, task })
}

#[cfg(unix)]
struct PooledConn {
    reader: BufReader<tokio::net::unix::OwnedReadHalf>,
    writer: tokio::net::unix::OwnedWriteHalf,
}

#[cfg(not(unix))]
struct PooledConn {
    reader: BufReader<tokio::net::tcp::OwnedReadHalf>,
    writer: tokio::net::tcp::OwnedWriteHalf,
}

/// Active NDJSON subscription stream receiving `DaemonIpcEvent` notifications from `prismlink daemon`.
pub struct DaemonEventStream {
    conn: PooledConn,
}

impl DaemonEventStream {
    pub async fn next_event(&mut self) -> Result<Option<DaemonIpcEvent>, DaemonError> {
        let line = read_bounded_line(
            &mut self.conn.reader,
            MAX_IPC_LINE_BYTES,
            Duration::from_secs(75),
        )
        .await?;
        let Some(raw) = line else {
            return Ok(None);
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(Some(DaemonIpcEvent::Heartbeat));
        }
        serde_json::from_str::<DaemonIpcEvent>(trimmed)
            .map(Some)
            .map_err(|e| DaemonError::Ipc(format!("invalid daemon IPC event: {e}")))
    }
}

/// Persistent pooled local IPC client used by Tauri GUI (`apps/desktop-launcher`) & CLI tools.
/// Reuses an authenticated connection across RPC calls and reconnects transparently on EOF.
#[derive(Clone)]
pub struct DaemonIpcClient {
    path: PathBuf,
    pool: Arc<tokio::sync::Mutex<Option<PooledConn>>>,
}

impl DaemonIpcClient {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            pool: Arc::new(tokio::sync::Mutex::new(None)),
        }
    }

    pub fn default_client() -> Self {
        Self::new(default_daemon_ipc_path())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(unix)]
    async fn connect_raw(&self) -> Result<PooledConn, DaemonError> {
        use tokio::net::UnixStream;

        let stream = tokio::time::timeout(IPC_IO_TIMEOUT, UnixStream::connect(&self.path))
            .await
            .map_err(|_| DaemonError::Ipc("timed out connecting to daemon socket".into()))?
            .map_err(|e| DaemonError::Ipc(format!("failed to connect to daemon socket: {e}")))?;
        let expected_uid = unsafe { libc::geteuid() };
        let peer_uid_ok = stream
            .peer_cred()
            .map(|c| c.uid() == expected_uid)
            .unwrap_or(false);
        if !peer_uid_ok {
            return Err(DaemonError::Ipc(
                "refusing daemon IPC socket owned by a different UID".into(),
            ));
        }
        let (reader, writer) = stream.into_split();
        Ok(PooledConn {
            reader: BufReader::new(reader),
            writer,
        })
    }

    #[cfg(not(unix))]
    async fn connect_raw(&self) -> Result<PooledConn, DaemonError> {
        use tokio::net::TcpStream;

        let raw = tokio::fs::read_to_string(&self.path)
            .await
            .map_err(|e| DaemonError::Ipc(format!("failed to read daemon IPC meta: {e}")))?;
        let meta: serde_json::Value = serde_json::from_str(&raw)
            .map_err(|e| DaemonError::Ipc(format!("invalid daemon IPC meta: {e}")))?;
        let addr = meta["addr"]
            .as_str()
            .ok_or_else(|| DaemonError::Ipc("missing addr in IPC meta".into()))?;
        let token = meta["token"]
            .as_str()
            .ok_or_else(|| DaemonError::Ipc("missing token in IPC meta".into()))?;

        let stream = tokio::time::timeout(IPC_IO_TIMEOUT, TcpStream::connect(addr))
            .await
            .map_err(|_| DaemonError::Ipc("timed out connecting to daemon IPC".into()))??;
        let (reader, mut writer) = stream.into_split();
        let auth_line = format!("{token}\n");
        tokio::time::timeout(IPC_IO_TIMEOUT, writer.write_all(auth_line.as_bytes()))
            .await
            .map_err(|_| DaemonError::Ipc("timed out writing IPC auth".into()))??;
        writer.flush().await?;
        Ok(PooledConn {
            reader: BufReader::new(reader),
            writer,
        })
    }

    async fn send_on(
        conn: &mut PooledConn,
        line: &str,
        timeout: Duration,
    ) -> Result<DaemonIpcResponse, DaemonError> {
        tokio::time::timeout(IPC_IO_TIMEOUT, conn.writer.write_all(line.as_bytes()))
            .await
            .map_err(|_| DaemonError::Ipc("timed out writing IPC request".into()))??;
        conn.writer.flush().await?;
        let resp_line = read_bounded_line(&mut conn.reader, MAX_IPC_RESPONSE_BYTES, timeout)
            .await?
            .ok_or_else(|| DaemonError::Ipc("daemon closed IPC stream".into()))?;
        serde_json::from_str(&resp_line)
            .map_err(|e| DaemonError::Ipc(format!("invalid IPC response: {e}")))
    }

    pub async fn call(&self, req: &DaemonIpcRequest) -> Result<DaemonIpcResponse, DaemonError> {
        let mut line = serde_json::to_string(req)
            .map_err(|e| DaemonError::Ipc(format!("serialize IPC request failed: {e}")))?;
        line.push('\n');
        let timeout = req.response_timeout();

        // Long-running requests (send_file / connect_peer / fetch_blob) use a dedicated connection
        // so they never stall pooled UI RPCs behind them.
        if timeout > IPC_IO_TIMEOUT {
            let mut dedicated = self.connect_raw().await?;
            return Self::send_on(&mut dedicated, &line, timeout).await;
        }

        let mut guard = self.pool.lock().await;
        let reused = guard.is_some();
        if guard.is_none() {
            *guard = Some(self.connect_raw().await?);
        }
        let first_res = Self::send_on(guard.as_mut().unwrap(), &line, timeout).await;
        match first_res {
            Ok(resp) => Ok(resp),
            Err(err) => {
                // Drop broken pooled connection. Only retry on a fresh connection when we had
                // reused an old idle socket AND the request is an idempotent read (never replay
                // a mutation after a write may already have been processed).
                *guard = None;
                if reused && req.is_idempotent_read() {
                    let mut fresh = self.connect_raw().await?;
                    let res = Self::send_on(&mut fresh, &line, timeout).await;
                    if res.is_ok() {
                        *guard = Some(fresh);
                    }
                    res
                } else {
                    Err(err)
                }
            }
        }
    }

    /// Open a dedicated streaming NDJSON connection for real-time daemon events.
    pub async fn subscribe_events(&self) -> Result<DaemonEventStream, DaemonError> {
        let mut conn = self.connect_raw().await?;
        let mut line = serde_json::to_string(&DaemonIpcRequest::SubscribeEvents)
            .map_err(|e| DaemonError::Ipc(format!("serialize subscribe failed: {e}")))?;
        line.push('\n');
        match Self::send_on(&mut conn, &line, IPC_IO_TIMEOUT).await? {
            DaemonIpcResponse::Ok { .. } => Ok(DaemonEventStream { conn }),
            DaemonIpcResponse::Error { message } => Err(DaemonError::Ipc(message)),
        }
    }
}

pub fn parse_device_id(s: &str) -> Result<DeviceId, DaemonError> {
    s.parse::<DeviceId>().map_err(DaemonError::Protocol)
}

#[allow(dead_code)]
fn _ensure_approval_snapshot_serializable(_: &PendingMediaApprovalSnapshot) {}
