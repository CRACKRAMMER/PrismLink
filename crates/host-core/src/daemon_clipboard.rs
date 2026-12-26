//! Lightweight local IPC bridge from `HostServer` to the user-session `prismlink daemon`.
//!
//! When `prismlink daemon` is running:
//! 1. Native paired peers that are already online on `PeerDaemon` with `core.clipboard` allowed
//!    have their legacy V1 `ChannelId::Clipboard` suppressed (eliminating double-sync & watcher races).
//! 2. WebRTC browser sessions and unpaired/daemon-offline V1 sessions bridge OS clipboard reads &
//!    writes through `prismlink daemon`'s single OS watcher (`read_current` / `write_current`),
//!    falling back seamlessly to the local platform `ClipboardBackend` whenever the daemon stops.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use prismlink_media_common::{ClipboardFormatMeta, ClipboardOfferMeta};
use prismlink_protocol::DeviceId;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, watch};

use crate::{ClipboardBackend, ClipboardLazyFetcher, HostError};

const IPC_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_IPC_RESPONSE_BYTES: usize = 12 * 1024 * 1024;
/// Raw payload limit for inline Base64 JSON IPC (`8 MiB` raw -> ~10.7 MiB Base64 < 12 MiB line cap).
const MAX_INLINE_IPC_CLIPBOARD_BYTES: usize = 8 * 1024 * 1024;
/// Maximum raw payload accepted across the Host -> PeerDaemon clipboard bridge (matches Clipboard V2 64 MiB cap).
const MAX_BRIDGED_CLIPBOARD_BYTES: usize = 64 * 1024 * 1024;

fn clipboard_staging_dir() -> PathBuf {
    daemon_ipc_path()
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("clipboard-bridge-staging")
}

struct StagedPayloadGuard(PathBuf);

impl Drop for StagedPayloadGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn stage_large_clipboard_payload(bytes: &[u8]) -> Result<StagedPayloadGuard, HostError> {
    use std::io::Write;
    let dir = clipboard_staging_dir();
    std::fs::create_dir_all(&dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let nonce = rand::random::<u64>();
    let path = dir.join(format!("clip-{pid}-{seq}-{nonce:016x}.bin"));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = opts.open(&path)?;
    file.write_all(bytes)?;
    file.flush()?;
    Ok(StagedPayloadGuard(path))
}

fn read_and_unlink_staged_clipboard_payload(path_str: &str) -> Result<Vec<u8>, HostError> {
    use std::io::Read;
    let staging_dir = clipboard_staging_dir();
    let canon_dir = std::fs::canonicalize(&staging_dir)
        .map_err(|e| HostError::Clipboard(format!("clipboard staging dir unavailable: {e}")))?;
    let candidate = std::path::Path::new(path_str);
    if !candidate.is_absolute() {
        return Err(HostError::Clipboard(
            "staged clipboard path must be absolute".into(),
        ));
    }
    let file_name = candidate
        .file_name()
        .ok_or_else(|| HostError::Clipboard("staged clipboard path missing file name".into()))?;
    let expected_parent = candidate
        .parent()
        .and_then(|p| std::fs::canonicalize(p).ok());
    if expected_parent.as_deref() != Some(canon_dir.as_path()) {
        return Err(HostError::Clipboard(
            "staged clipboard path escapes private staging directory".into(),
        ));
    }
    let safe_path = canon_dir.join(file_name);
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts
        .open(&safe_path)
        .map_err(|e| HostError::Clipboard(format!("failed to open staged clipboard file: {e}")))?;
    let meta = match file.metadata() {
        Ok(m) => m,
        Err(e) => {
            drop(file);
            let _ = std::fs::remove_file(&safe_path);
            return Err(HostError::Clipboard(format!(
                "failed to stat staged clipboard file: {e}"
            )));
        }
    };
    if !meta.is_file() {
        drop(file);
        let _ = std::fs::remove_file(&safe_path);
        return Err(HostError::Clipboard(
            "staged clipboard path must be a regular file".into(),
        ));
    }
    if meta.len() > MAX_BRIDGED_CLIPBOARD_BYTES as u64 {
        let len = meta.len();
        drop(file);
        let _ = std::fs::remove_file(&safe_path);
        return Err(HostError::Clipboard(format!(
            "staged clipboard payload ({len} bytes) exceeds 64 MiB limit"
        )));
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(1024 * 1024));
    let read_res = file
        .take(MAX_BRIDGED_CLIPBOARD_BYTES as u64 + 1)
        .read_to_end(&mut buf);
    let _ = std::fs::remove_file(&safe_path);
    read_res.map_err(|e| {
        HostError::Clipboard(format!("failed to read staged clipboard payload: {e}"))
    })?;
    if buf.len() > MAX_BRIDGED_CLIPBOARD_BYTES {
        return Err(HostError::Clipboard(
            "staged clipboard payload exceeded 64 MiB limit".into(),
        ));
    }
    Ok(buf)
}

static STAGING_SEQ: AtomicU64 = AtomicU64::new(1);

async fn read_bounded_line_with_timeout<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
    timeout: Duration,
) -> Option<String> {
    let mut out = Vec::new();
    loop {
        let buf = tokio::time::timeout(timeout, reader.fill_buf())
            .await
            .ok()?
            .ok()?;
        if buf.is_empty() {
            return (!out.is_empty())
                .then(|| String::from_utf8(out).ok())
                .flatten();
        }
        if let Some(nl_pos) = buf.iter().position(|&b| b == b'\n') {
            if out.len().saturating_add(nl_pos) > max_bytes {
                return None;
            }
            out.extend_from_slice(&buf[..nl_pos]);
            reader.consume(nl_pos + 1);
            break;
        }
        if out.len().saturating_add(buf.len()) > max_bytes {
            return None;
        }
        out.extend_from_slice(buf);
        let consumed = buf.len();
        reader.consume(consumed);
    }
    if out.last() == Some(&b'\r') {
        out.pop();
    }
    String::from_utf8(out).ok()
}

async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(
    reader: &mut R,
    max_bytes: usize,
) -> Option<String> {
    read_bounded_line_with_timeout(reader, max_bytes, IPC_TIMEOUT).await
}

fn daemon_ipc_path() -> PathBuf {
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

async fn call_daemon_ipc_checked(req: &serde_json::Value) -> Result<serde_json::Value, String> {
    let path = daemon_ipc_path();
    let line = serde_json::to_string(req).map_err(|e| format!("IPC serialize failed: {e}"))?;
    if line.len() >= MAX_IPC_RESPONSE_BYTES {
        return Err(format!(
            "IPC request exceeded {MAX_IPC_RESPONSE_BYTES}-byte frame cap"
        ));
    }
    #[cfg(unix)]
    let resp_line = {
        let stream = tokio::time::timeout(IPC_TIMEOUT, tokio::net::UnixStream::connect(&path))
            .await
            .map_err(|_| "daemon IPC connect timed out".to_owned())?
            .map_err(|e| format!("daemon IPC connect failed: {e}"))?;
        let expected_uid = unsafe { libc::geteuid() };
        if !stream
            .peer_cred()
            .map(|c| c.uid() == expected_uid)
            .unwrap_or(false)
        {
            return Err("daemon IPC peer UID mismatch".into());
        }
        let (reader, mut writer) = stream.into_split();
        let mut wire = line;
        wire.push('\n');
        tokio::time::timeout(IPC_TIMEOUT, writer.write_all(wire.as_bytes()))
            .await
            .map_err(|_| "daemon IPC write timed out".to_owned())?
            .map_err(|e| format!("daemon IPC write failed: {e}"))?;
        let _ = writer.flush().await;
        let mut buf_reader = BufReader::new(reader);
        read_bounded_line(&mut buf_reader, MAX_IPC_RESPONSE_BYTES)
            .await
            .ok_or_else(|| "daemon IPC response timed out or exceeded frame cap".to_owned())?
    };
    #[cfg(not(unix))]
    let resp_line = {
        let raw = tokio::fs::read_to_string(&path)
            .await
            .map_err(|e| format!("daemon IPC metadata read failed: {e}"))?;
        let meta: serde_json::Value =
            serde_json::from_str(&raw).map_err(|e| format!("invalid daemon IPC metadata: {e}"))?;
        let addr = meta["addr"]
            .as_str()
            .ok_or_else(|| "daemon IPC metadata missing addr".to_owned())?;
        let token = meta["token"]
            .as_str()
            .ok_or_else(|| "daemon IPC metadata missing token".to_owned())?;
        let stream = tokio::time::timeout(IPC_TIMEOUT, tokio::net::TcpStream::connect(addr))
            .await
            .map_err(|_| "daemon IPC connect timed out".to_owned())?
            .map_err(|e| format!("daemon IPC connect failed: {e}"))?;
        let (reader, mut writer) = stream.into_split();
        let payload = format!("{token}\n{line}\n");
        tokio::time::timeout(IPC_TIMEOUT, writer.write_all(payload.as_bytes()))
            .await
            .map_err(|_| "daemon IPC write timed out".to_owned())?
            .map_err(|e| format!("daemon IPC write failed: {e}"))?;
        let _ = writer.flush().await;
        let mut buf_reader = BufReader::new(reader);
        read_bounded_line(&mut buf_reader, MAX_IPC_RESPONSE_BYTES)
            .await
            .ok_or_else(|| "daemon IPC response timed out or exceeded frame cap".to_owned())?
    };
    let parsed: serde_json::Value = serde_json::from_str(resp_line.trim())
        .map_err(|e| format!("invalid daemon IPC response JSON: {e}"))?;
    if parsed.get("status").and_then(|s| s.as_str()) == Some("ok") {
        Ok(parsed
            .get("data")
            .cloned()
            .unwrap_or(serde_json::Value::Null))
    } else {
        let msg = parsed
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("daemon rejected clipboard IPC request");
        Err(msg.to_owned())
    }
}

async fn call_daemon_ipc_raw(req: &serde_json::Value) -> Option<serde_json::Value> {
    call_daemon_ipc_checked(req).await.ok()
}

/// Tracks which paired peers currently have active Clipboard V2 connections on local `prismlink daemon`
/// via the persistent `subscribe_events` NDJSON push stream (eliminating idle 3s/650ms polling).
pub struct DaemonClipboardTracker {
    daemon_online: AtomicBool,
    clipboard_epoch: watch::Sender<Option<u64>>,
    active_v2_peers: RwLock<HashSet<DeviceId>>,
    clipboard_changed: watch::Sender<()>,
}

impl DaemonClipboardTracker {
    pub fn spawn() -> Arc<Self> {
        let tracker = Arc::new(Self {
            daemon_online: AtomicBool::new(false),
            // Standalone hosts have no daemon policy until first contact.
            clipboard_epoch: watch::Sender::new(Some(0)),
            active_v2_peers: RwLock::new(HashSet::new()),
            clipboard_changed: watch::Sender::new(()),
        });
        let weak = Arc::downgrade(&tracker);
        tokio::spawn(async move {
            let mut backoff_ms: u64 = 1000;
            while let Some(t) = weak.upgrade() {
                let connected = t.run_event_subscription().await;
                if connected {
                    backoff_ms = 1000;
                } else {
                    t.daemon_online.store(false, Ordering::Release);
                    t.active_v2_peers.write().unwrap().clear();
                    backoff_ms = (backoff_ms * 2).min(5000);
                }
                drop(t);
                tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
            }
        });
        tracker
    }

    async fn run_event_subscription(&self) -> bool {
        let path = daemon_ipc_path();
        let sub_req = "{\"cmd\":\"subscribe_events\"}\n";
        #[cfg(unix)]
        let (mut buf_reader, mut _writer_guard) = {
            let Ok(Ok(stream)) =
                tokio::time::timeout(IPC_TIMEOUT, tokio::net::UnixStream::connect(&path)).await
            else {
                return false;
            };
            let expected_uid = unsafe { libc::geteuid() };
            if !stream
                .peer_cred()
                .map(|c| c.uid() == expected_uid)
                .unwrap_or(false)
            {
                return false;
            }
            let (reader, mut writer) = stream.into_split();
            if tokio::time::timeout(IPC_TIMEOUT, writer.write_all(sub_req.as_bytes()))
                .await
                .is_err()
                || writer.flush().await.is_err()
            {
                return false;
            }
            (BufReader::new(reader), writer)
        };
        #[cfg(not(unix))]
        let (mut buf_reader, mut _writer_guard) = {
            let Ok(raw) = tokio::fs::read_to_string(&path).await else {
                return false;
            };
            let Ok(meta) = serde_json::from_str::<serde_json::Value>(&raw) else {
                return false;
            };
            let (Some(addr), Some(token)) = (meta["addr"].as_str(), meta["token"].as_str()) else {
                return false;
            };
            let Ok(Ok(stream)) =
                tokio::time::timeout(IPC_TIMEOUT, tokio::net::TcpStream::connect(addr)).await
            else {
                return false;
            };
            let (reader, mut writer) = stream.into_split();
            let payload = format!("{token}\n{sub_req}");
            if tokio::time::timeout(IPC_TIMEOUT, writer.write_all(payload.as_bytes()))
                .await
                .is_err()
                || writer.flush().await.is_err()
            {
                return false;
            }
            (BufReader::new(reader), writer)
        };

        let Some(ack_line) = read_bounded_line(&mut buf_reader, 4096).await else {
            return false;
        };
        let Ok(ack) = serde_json::from_str::<serde_json::Value>(ack_line.trim()) else {
            return false;
        };
        if ack.get("status").and_then(|v| v.as_str()) != Some("ok") {
            // Older daemon without subscribe_events: fall back to a single refresh cycle.
            self.refresh_once().await;
            return false;
        }

        // Initial snapshot sync on subscription connect.
        self.refresh_once().await;
        self.clipboard_changed.send_replace(());

        while let Some(ev_line) =
            read_bounded_line_with_timeout(&mut buf_reader, 64 * 1024, Duration::from_secs(75))
                .await
        {
            let Ok(ev) = serde_json::from_str::<serde_json::Value>(ev_line.trim()) else {
                continue;
            };
            match ev.get("event").and_then(|v| v.as_str()) {
                Some("peers_changed") | Some("config_reloaded") => {
                    self.refresh_once().await;
                }
                Some("clipboard_changed") => {
                    self.clipboard_changed.send_replace(());
                }
                _ => {}
            }
        }
        true
    }

    pub(crate) fn clipboard_policy(&self) -> watch::Receiver<Option<u64>> {
        self.clipboard_epoch.subscribe()
    }

    async fn refresh_once(&self) {
        // Invalidate ongoing transfers on a policy change, including a quick off/on.
        let epoch = call_daemon_ipc_raw(&serde_json::json!({"cmd":"get_status"}))
            .await
            .and_then(|status| status["clipboard_epoch"].as_u64());
        if self.clipboard_epoch.send_if_modified(|current| {
            let changed = *current != epoch;
            *current = epoch;
            changed
        }) {
            self.clipboard_changed.send_replace(());
        }
        let req = serde_json::json!({ "cmd": "list_paired_devices" });
        match call_daemon_ipc_raw(&req).await {
            Some(data) => {
                let mut set = HashSet::new();
                if let Some(arr) = data.as_array() {
                    for row in arr {
                        let connected = row
                            .get("connected")
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        if !connected {
                            continue;
                        }
                        let rec = row.get("record");
                        let revoked = rec
                            .and_then(|r| r.get("revoked"))
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        let allow_clip = rec
                            .and_then(|r| r.get("acl"))
                            .and_then(|a| a.get("allow_clipboard"))
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        let blocked = rec
                            .and_then(|r| r.get("acl"))
                            .and_then(|a| a.get("rules"))
                            .and_then(|r| r.get("block.clipboard"))
                            .and_then(|v| v.as_bool())
                            .unwrap_or(false);
                        if !revoked
                            && allow_clip
                            && !blocked
                            && let Some(id_str) = rec
                                .and_then(|r| r.get("device_id"))
                                .and_then(|v| v.as_str())
                            && let Ok(id) = id_str.parse::<DeviceId>()
                        {
                            set.insert(id);
                        }
                    }
                }
                *self.active_v2_peers.write().unwrap() = set;
                self.daemon_online.store(true, Ordering::Release);
            }
            None => {
                self.daemon_online.store(false, Ordering::Release);
                self.active_v2_peers.write().unwrap().clear();
            }
        }
    }

    pub fn is_daemon_online(&self) -> bool {
        self.daemon_online.load(Ordering::Acquire)
    }

    /// Returns `true` if `peer_id` is currently connected on `prismlink daemon` with clipboard sync active,
    /// meaning V1 `ChannelId::Clipboard` should be suppressed to prevent double-sync & watcher races.
    pub fn is_peer_v2_active(&self, peer_id: DeviceId) -> bool {
        self.is_daemon_online() && self.active_v2_peers.read().unwrap().contains(&peer_id)
    }
}

pub type ClipboardFallbackFactory = Arc<dyn Fn() -> Arc<dyn ClipboardBackend> + Send + Sync>;

/// Unified Host `ClipboardBackend` that delegates to `prismlink daemon`'s single OS clipboard
/// watcher when the daemon is online, and lazily constructs `fallback` ONLY when running standalone
/// without `PeerDaemon` (avoiding duplicate OS clipboard watcher threads on macOS/Windows).
pub struct DaemonIpcClipboardBridge {
    tracker: Arc<DaemonClipboardTracker>,
    fallback: Arc<OnceLock<Option<Arc<dyn ClipboardBackend>>>>,
    fallback_factory: Option<ClipboardFallbackFactory>,
    fallback_forwarder_started: Arc<AtomicBool>,
    tx: broadcast::Sender<ClipboardOfferMeta>,
    offer_seq: Arc<AtomicU64>,
}

impl DaemonIpcClipboardBridge {
    pub fn new(
        tracker: Arc<DaemonClipboardTracker>,
        fallback: Option<Arc<dyn ClipboardBackend>>,
    ) -> Arc<Self> {
        let cell = Arc::new(OnceLock::new());
        if fallback.is_some() {
            let _ = cell.set(fallback);
        }
        Self::new_inner(tracker, cell, None)
    }

    pub fn new_lazy(
        tracker: Arc<DaemonClipboardTracker>,
        factory: ClipboardFallbackFactory,
    ) -> Arc<Self> {
        Self::new_inner(tracker, Arc::new(OnceLock::new()), Some(factory))
    }

    fn get_or_init_fallback(&self) -> Option<Arc<dyn ClipboardBackend>> {
        let fb = self
            .fallback
            .get_or_init(|| self.fallback_factory.as_ref().map(|f| f()))
            .clone();
        if let Some(ref backend) = fb
            && !self.fallback_forwarder_started.swap(true, Ordering::AcqRel)
        {
            let mut rx = backend.subscribe_local_changes();
            let tx_fb = self.tx.clone();
            let tr = self.tracker.clone();
            tokio::spawn(async move {
                loop {
                    match rx.recv().await {
                        Ok(offer) => {
                            if !tr.is_daemon_online() && tr.clipboard_epoch.borrow().is_some() {
                                let _ = tx_fb.send(offer);
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
        }
        fb
    }

    fn new_inner(
        tracker: Arc<DaemonClipboardTracker>,
        fallback: Arc<OnceLock<Option<Arc<dyn ClipboardBackend>>>>,
        fallback_factory: Option<ClipboardFallbackFactory>,
    ) -> Arc<Self> {
        let (tx, _) = broadcast::channel(32);
        let offer_seq = Arc::new(AtomicU64::new(1));
        let bridge = Arc::new(Self {
            tracker: tracker.clone(),
            fallback,
            fallback_factory,
            fallback_forwarder_started: Arc::new(AtomicBool::new(false)),
            tx: tx.clone(),
            offer_seq: offer_seq.clone(),
        });

        // If an eager fallback was already supplied, wire its local-change forwarder now.
        if bridge.fallback.get().and_then(|o| o.as_ref()).is_some() {
            let _ = bridge.get_or_init_fallback();
        }

        // Event-driven daemon clipboard pull: woken instantaneously by `ClipboardChanged` push
        // events (with a 15s fallback safety check only while an active WebRTC/V1 subscriber exists).
        let weak = Arc::downgrade(&bridge);
        // Each bridge observes the latest event independently, including changes during IPC.
        let mut changed = tracker.clipboard_changed.subscribe();
        tokio::spawn(async move {
            let mut last_blake3: Option<String> = None;
            loop {
                tokio::select! {
                    result = changed.changed() => if result.is_err() { break; },
                    _ = tokio::time::sleep(Duration::from_secs(15)) => {}
                }
                let Some(b) = weak.upgrade() else { break };
                let policy = b.tracker.clipboard_policy();
                let Some(epoch) = *policy.borrow() else {
                    last_blake3 = None;
                    continue;
                };
                if b.tx.receiver_count() == 0 {
                    continue;
                }
                if !b.tracker.is_daemon_online() {
                    // Daemon is offline while a session wants clipboard sync -> lazily spin up fallback.
                    let _ = b.get_or_init_fallback();
                    continue;
                }
                let req = serde_json::json!({
                    "cmd": "plugin_action",
                    "plugin_id": "core.clipboard",
                    "action": "read_current",
                    "params": {"clipboard_epoch": epoch, "offer_only":true, "if_none_match_blake3": last_blake3}
                });
                let Some(data) = call_daemon_ipc_raw(&req).await else {
                    continue;
                };
                if data.is_null() {
                    last_blake3 = None;
                    continue;
                }
                if data["unchanged"].as_bool() == Some(true) {
                    continue;
                }
                let (Some(hash), Some(mime), Some(byte_len), Ok(sha)) = (
                    data["blake3_hex"].as_str(),
                    data["mime_type"].as_str(),
                    data["byte_len"].as_u64(),
                    serde_json::from_value::<[u8; 32]>(data["sha256"].clone()),
                ) else {
                    continue;
                };
                if policy.has_changed().unwrap_or(true) || last_blake3.as_deref() == Some(hash) {
                    continue;
                }
                last_blake3 = Some(hash.to_owned());
                let offer_id = b.offer_seq.fetch_add(1, Ordering::AcqRel);
                let _ = b.tx.send(ClipboardOfferMeta {
                    offer_id,
                    sha256_hash: sha,
                    formats: vec![ClipboardFormatMeta {
                        mime_type: mime.to_owned(),
                        byte_len,
                    }],
                });
            }
        });

        bridge
    }
}

#[async_trait]
impl ClipboardBackend for DaemonIpcClipboardBridge {
    async fn advertise_remote_offer(
        &self,
        offer: ClipboardOfferMeta,
        fetcher: Arc<dyn ClipboardLazyFetcher>,
    ) -> Result<(), HostError> {
        let policy = self.tracker.clipboard_policy();
        let Some(epoch) = *policy.borrow() else {
            return Err(HostError::Clipboard("clipboard sync is disabled".into()));
        };
        if self.tracker.is_daemon_online() {
            // Prefer text or PNG format and push directly to daemon's single OS applier.
            let picked = offer
                .formats
                .iter()
                .find(|f| {
                    matches!(
                        f.mime_type.as_str(),
                        "text/plain;charset=utf-8" | "text/plain" | "UTF8_STRING" | "image/png"
                    )
                })
                .map(|f| f.mime_type.clone());
            if let Some(mime) = picked {
                // A session fetcher must finish any in-progress frame on the shared transport.
                let bytes = fetcher.fetch_mime(offer.offer_id, &mime).await?;
                if policy.has_changed().unwrap_or(true) {
                    return Err(HostError::Clipboard("clipboard policy changed".into()));
                }
                if bytes.len() > MAX_BRIDGED_CLIPBOARD_BYTES {
                    return Err(HostError::Clipboard(format!(
                        "bridged clipboard payload ({} bytes) exceeds 64 MiB limit",
                        bytes.len()
                    )));
                }
                let canonical_mime = if mime.starts_with("image/") {
                    "image/png"
                } else {
                    "text/plain;charset=utf-8"
                };
                // Keep inline IPC safely under the 12 MiB JSON frame cap (8 MiB raw -> ~10.7 MiB base64);
                // hand off larger payloads — or JSON-escaped text that expands near the cap — via a 0600 private staging file.
                let mut _staged_guard: Option<StagedPayloadGuard> = None;
                let build_req = |mut params: serde_json::Value| {
                    params["clipboard_epoch"] = epoch.into();
                    serde_json::json!({
                        "cmd": "plugin_action",
                        "plugin_id": "core.clipboard",
                        "action": "write_current",
                        "params": params,
                    })
                };
                let inline_req = if bytes.len() <= MAX_INLINE_IPC_CLIPBOARD_BYTES {
                    let params = if mime.starts_with("image/") {
                        serde_json::json!({
                            "mime_type": canonical_mime,
                            "data_base64": encode_base64(&bytes),
                        })
                    } else {
                        let text = String::from_utf8_lossy(&bytes).into_owned();
                        serde_json::json!({
                            "mime_type": canonical_mime,
                            "text": text,
                        })
                    };
                    let candidate = build_req(params);
                    let encoded_len = serde_json::to_string(&candidate)
                        .map(|s| s.len())
                        .unwrap_or(usize::MAX);
                    (encoded_len < MAX_IPC_RESPONSE_BYTES.saturating_sub(4096)).then_some(candidate)
                } else {
                    None
                };
                let req = if let Some(req) = inline_req {
                    req
                } else {
                    let guard = stage_large_clipboard_payload(&bytes)?;
                    let params = serde_json::json!({
                        "mime_type": canonical_mime,
                        "payload_path": guard.0.to_string_lossy(),
                    });
                    _staged_guard = Some(guard);
                    build_req(params)
                };
                // Propagate IPC/daemon errors loudly; NEVER silently succeed and NEVER bypass
                // PeerDaemon to write directly to OS clipboard while PeerDaemon is online!
                call_daemon_ipc_checked(&req)
                    .await
                    .map_err(HostError::Clipboard)?;
            }
            return Ok(());
        }
        if let Some(fb) = self.get_or_init_fallback() {
            fb.advertise_remote_offer(offer, fetcher).await
        } else {
            Ok(())
        }
    }

    async fn read_local_mime(&self, mime_type: &str) -> Result<Bytes, HostError> {
        let mime_matches = |actual: &str, requested: &str| {
            actual == requested
                || (actual.starts_with("text/plain")
                    && matches!(
                        requested,
                        "text/plain;charset=utf-8" | "text/plain" | "UTF8_STRING"
                    ))
        };
        let mut policy = self.tracker.clipboard_policy();
        let Some(epoch) = *policy.borrow() else {
            return Err(HostError::Clipboard("clipboard sync is disabled".into()));
        };
        if self.tracker.is_daemon_online() {
            // The daemon owns the bytes. An old offer never authorizes a later read.
            let req = serde_json::json!({
                "cmd": "plugin_action",
                "plugin_id": "core.clipboard",
                "action": "read_current",
                "params": {"clipboard_epoch":epoch}
            });
            if let Some(data) = call_daemon_ipc_raw(&req).await {
                // Finish consuming staged files even if revocation raced this IPC response.
                let checked_bytes = |raw| {
                    if policy.has_changed().unwrap_or(true) {
                        Err(HostError::Clipboard("clipboard policy changed".into()))
                    } else {
                        Ok(Bytes::from(raw))
                    }
                };
                let actual_mime = data
                    .get("mime_type")
                    .and_then(|v| v.as_str())
                    .unwrap_or("text/plain;charset=utf-8");
                if !mime_matches(actual_mime, mime_type) {
                    if let Some(path_str) = data.get("payload_path").and_then(|v| v.as_str()) {
                        let _ = read_and_unlink_staged_clipboard_payload(path_str);
                    }
                    return Err(HostError::Clipboard(format!(
                        "requested MIME '{mime_type}' unavailable (current is '{actual_mime}')"
                    )));
                }
                if let Some(b64) = data.get("data_base64").and_then(|v| v.as_str())
                    && let Ok(raw) = decode_base64(b64)
                {
                    return checked_bytes(raw);
                }
                if let Some(path_str) = data.get("payload_path").and_then(|v| v.as_str()) {
                    let raw = read_and_unlink_staged_clipboard_payload(path_str)?;
                    return checked_bytes(raw);
                }
            }
            return Err(HostError::Clipboard("clipboard content unavailable".into()));
        }
        if let Some(fb) = self.get_or_init_fallback() {
            tokio::select! {
                biased;
                _ = policy.changed() => Err(HostError::Clipboard("clipboard policy changed".into())),
                result = fb.read_local_mime(mime_type) => result,
            }
        } else {
            Err(HostError::Clipboard("clipboard backend unavailable".into()))
        }
    }

    fn subscribe_local_changes(&self) -> broadcast::Receiver<ClipboardOfferMeta> {
        self.tx.subscribe()
    }
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn decode_base64(input: &str) -> Result<Vec<u8>, ()> {
    let mut vals = Vec::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            vals.push(64u8);
            continue;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(()),
        };
        vals.push(v);
    }
    if !vals.len().is_multiple_of(4) {
        return Err(());
    }
    let mut out = Vec::with_capacity((vals.len() / 4) * 3);
    for chunk in vals.as_chunks::<4>().0 {
        if chunk[0] == 64 || chunk[1] == 64 {
            return Err(());
        }
        out.push((chunk[0] << 2) | (chunk[1] >> 4));
        if chunk[2] != 64 {
            out.push((chunk[1] << 4) | (chunk[2] >> 2));
            if chunk[3] != 64 {
                out.push((chunk[2] << 6) | chunk[3]);
            }
        }
    }
    Ok(out)
}
