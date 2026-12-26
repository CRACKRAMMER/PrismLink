//! P1 Reserved Extension Plugins (`ext.touchpad`, `ext.remotefs`, `ext.commands`).
//!
//! Security invariants:
//! - ALL THREE P1 extensions are **default-disabled (`false`)** in `PerPeerAcl` and strictly gated
//!   by `PluginBus` fail-closed ACL enforcement before reaching any handler.
//! - `ext.touchpad` injects lightweight relative pointer/key/presenter events over the control plane
//!   WITHOUT starting any screen capture, encoder, or media session.
//! - `ext.remotefs` enforces strict canonical root confinement, blocks path traversal / symlink
//!   escapes / sensitive credential files, and enforces BLAKE3 optimistic `etag` concurrency checks.
//! - `ext.commands` ONLY executes static `command_id` entries defined in local `commands.toml`
//!   via direct `argv` execution (NEVER `sh -c`, NEVER accepts raw shell strings from peers).

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use async_trait::async_trait;
use bytes::Bytes;
use prismlink_net::BoxedBulkStream;
use prismlink_protocol::DeviceId;
use prismlink_protocol::proto::{
    BulkStreamKindProto, PluginEnvelope, RemoteCommandEntryProto, RemoteCommandInvokeMsg,
    RemoteCommandListMsg, RemoteCommandResultMsg, RemoteFsEntryProto, RemoteFsOpProto,
    RemoteFsRequestMsg, RemoteFsResponseMsg, TouchpadActionProto, TouchpadEventMsg,
};
use prost::Message;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Semaphore;

use crate::{BulkStreamMeta, PeerPlugin, PerPeerAcl, PluginContext, PluginError};

pub const PLUGIN_ID_TOUCHPAD: &str = "ext.touchpad";
pub const MSG_TOUCHPAD_EVENT: u32 = 1;

pub const PLUGIN_ID_REMOTEFS: &str = "ext.remotefs";
pub const MSG_REMOTEFS_REQUEST: u32 = 1;
pub const MSG_REMOTEFS_RESPONSE: u32 = 2;

pub const PLUGIN_ID_COMMANDS: &str = "ext.commands";
pub const MSG_COMMANDS_LIST_REQ: u32 = 1;
pub const MSG_COMMANDS_LIST_RESP: u32 = 2;
pub const MSG_COMMANDS_INVOKE: u32 = 3;
pub const MSG_COMMANDS_RESULT: u32 = 4;

// ============================================================================
// P1 Extension 6: ext.touchpad (Screenless Virtual Touchpad / Keyboard / Presenter)
// ============================================================================

#[async_trait]
pub trait TouchpadPlatformBridge: Send + Sync {
    async fn handle_touchpad_event(
        &self,
        from_peer: DeviceId,
        ev: &TouchpadEventMsg,
    ) -> Result<(), String>;
}

pub struct NoopTouchpadBridge;

#[async_trait]
impl TouchpadPlatformBridge for NoopTouchpadBridge {
    async fn handle_touchpad_event(
        &self,
        _from_peer: DeviceId,
        _ev: &TouchpadEventMsg,
    ) -> Result<(), String> {
        Ok(())
    }
}

pub struct TouchpadPlugin {
    bridge: Arc<dyn TouchpadPlatformBridge>,
}

impl TouchpadPlugin {
    pub fn new(bridge: Arc<dyn TouchpadPlatformBridge>) -> Self {
        Self { bridge }
    }

    pub async fn send_event(
        &self,
        ctx: &PluginContext,
        peer_id: DeviceId,
        ev: &TouchpadEventMsg,
    ) -> Result<(), PluginError> {
        let _ = ctx
            .send_message(peer_id, PLUGIN_ID_TOUCHPAD, MSG_TOUCHPAD_EVENT, 0, ev)
            .await?;
        Ok(())
    }
}

#[async_trait]
impl PeerPlugin for TouchpadPlugin {
    fn id(&self) -> &'static str {
        PLUGIN_ID_TOUCHPAD
    }

    fn is_allowed(&self, acl: &PerPeerAcl) -> bool {
        acl.allow_touchpad
    }

    async fn on_message(
        &self,
        _ctx: &PluginContext,
        peer_id: DeviceId,
        envelope: PluginEnvelope,
    ) -> Result<(), PluginError> {
        if envelope.msg_type != MSG_TOUCHPAD_EVENT {
            return Ok(());
        }
        let ev = TouchpadEventMsg::decode(envelope.payload)
            .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
        let action = TouchpadActionProto::try_from(ev.action)
            .unwrap_or(TouchpadActionProto::TouchpadActionUnspecified);
        if action == TouchpadActionProto::TouchpadActionUnspecified {
            return Err(PluginError::InvalidPayload(
                "unspecified touchpad action".into(),
            ));
        }
        self.bridge
            .handle_touchpad_event(peer_id, &ev)
            .await
            .map_err(PluginError::InvalidPayload)
    }
}

// ============================================================================
// P1 Extension 7: ext.remotefs (Rooted Safe Browse & Optimistic-ETag Edit)
// ============================================================================

const REMOTEFS_MAX_TRANSFER_BYTES: u64 = 64 * 1024 * 1024;
const REMOTEFS_MAX_LIST_ENTRIES: usize = 250;
const REMOTEFS_LIST_ETAG_MAX_BYTES: u64 = 4 * 1024 * 1024;
const REMOTEFS_PENDING_TTL: Duration = Duration::from_secs(120);
const REMOTEFS_MAX_PENDING_PER_PEER: usize = 32;
const REMOTEFS_BULK_IO_TIMEOUT: Duration = Duration::from_secs(60);

const COMMAND_EXEC_TIMEOUT: Duration = Duration::from_secs(15);
const COMMAND_MAX_CONCURRENT: usize = 4;
const COMMAND_MAX_STDOUT_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone)]
enum PendingRemoteFsTransfer {
    Read {
        path: PathBuf,
        expected_len: u64,
        created_at: Instant,
    },
    Write {
        path: PathBuf,
        expected_etag: String,
        max_bytes: u64,
        created_at: Instant,
    },
}

impl PendingRemoteFsTransfer {
    fn created_at(&self) -> Instant {
        match self {
            Self::Read { created_at, .. } | Self::Write { created_at, .. } => *created_at,
        }
    }
}

pub struct RemoteFsPlugin {
    root_dir: PathBuf,
    allow_delete: bool,
    pending_transfers: Mutex<HashMap<(DeviceId, String), PendingRemoteFsTransfer>>,
}

impl RemoteFsPlugin {
    pub fn new(root_dir: PathBuf, allow_delete: bool) -> Result<Self, PluginError> {
        fs::create_dir_all(&root_dir)?;
        let canon_root = fs::canonicalize(&root_dir)?;
        Ok(Self {
            root_dir: canon_root,
            allow_delete,
            pending_transfers: Mutex::new(HashMap::new()),
        })
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    fn is_sensitive_denied(canon: &Path) -> bool {
        let comps: Vec<String> = canon
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => s.to_str().map(|v| v.to_ascii_lowercase()),
                _ => None,
            })
            .collect();
        if let Some(last) = comps.last()
            && matches!(
                last.as_str(),
                "host_identity.key"
                    | "client_identity.key"
                    | "device_identity.key"
                    | "paired_devices.toml"
                    | "adb_identity_rsa.pem"
                    | "commands.toml"
                    | "authorized_clients.toml"
                    | "known_hosts.toml"
                    | "host.toml"
                    | "daemon.toml"
                    | "web_tls_key.pem"
                    | "web_tls_cert.pem"
                    | "admin_session.json"
                    | "audit_log.jsonl"
                    | "daemon-ipc.json"
                    | ".prismlink-host"
                    | ".bashrc"
                    | ".bash_profile"
                    | ".zshrc"
                    | ".zprofile"
                    | ".zshenv"
                    | ".profile"
                    | ".xinitrc"
                    | ".xprofile"
            )
        {
            return true;
        }
        if comps
            .iter()
            .any(|c| matches!(c.as_str(), ".ssh" | ".gnupg" | ".aws" | ".kube" | ".docker"))
        {
            return true;
        }
        // Reject OS startup/autostart/LaunchAgent/PrismLink config & data subdirectories
        for pair in comps.windows(2) {
            if matches!(
                (pair[0].as_str(), pair[1].as_str()),
                (".config", "autostart")
                    | (".config", "systemd")
                    | (".config", "prismlink")
                    | (".prismlink-host", _)
                    | ("library", "launchagents")
                    | ("library", "launchdaemons")
                    | ("application support", "prismlink")
                    | ("programs", "startup")
                    | ("roaming", "prismlink")
                    | ("local", "prismlink")
            ) {
                return true;
            }
        }
        for triple in comps.windows(3) {
            if matches!(
                (triple[0].as_str(), triple[1].as_str(), triple[2].as_str()),
                (".local", "share", "prismlink")
                    | (".local", "state", "prismlink")
                    | ("start menu", "programs", "startup")
            ) {
                return true;
            }
        }
        false
    }

    /// Resolve `rel_path` strictly inside `self.root_dir`, rejecting absolute paths, `..`,
    /// symlinks escaping root, symlink leaf targets, and sensitive configuration/credential files.
    pub fn resolve_safe_path(&self, rel_path: &str, must_exist: bool) -> Result<PathBuf, String> {
        Self::resolve_safe_path_in_root(&self.root_dir, rel_path, must_exist)
    }

    fn resolve_safe_path_in_root(
        root_dir: &Path,
        rel_path: &str,
        must_exist: bool,
    ) -> Result<PathBuf, String> {
        let trimmed = rel_path.trim();
        if trimmed.starts_with('/') || trimmed.starts_with('\\') || trimmed.contains('\0') {
            return Err("absolute or malformed path rejected".into());
        }
        let canon_root =
            fs::canonicalize(root_dir).map_err(|e| format!("canonicalize remotefs root: {e}"))?;
        let mut target = canon_root.clone();
        if !trimmed.is_empty() {
            for comp in Path::new(trimmed).components() {
                match comp {
                    Component::Normal(seg) => {
                        let s = seg
                            .to_str()
                            .ok_or_else(|| "non-utf8 path component".to_owned())?;
                        if s == "." || s == ".." || s.contains('\\') || s.contains(':') {
                            return Err("unsafe path component rejected".into());
                        }
                        target.push(s);
                    }
                    Component::CurDir => {}
                    Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                        return Err("path traversal rejected".into());
                    }
                }
            }
        }
        let resolved = if must_exist {
            let meta = fs::symlink_metadata(&target).map_err(|e| format!("path not found: {e}"))?;
            if meta.file_type().is_symlink() {
                return Err("symlink target rejected".into());
            }
            fs::canonicalize(&target).map_err(|e| format!("path not found: {e}"))?
        } else {
            if trimmed.is_empty() {
                return Err("target path cannot be empty".into());
            }
            let parent = target
                .parent()
                .ok_or_else(|| "missing parent directory".to_owned())?;
            let canon_parent =
                fs::canonicalize(parent).map_err(|e| format!("parent directory not found: {e}"))?;
            if !canon_parent.starts_with(&canon_root) {
                return Err("symlink escape outside root rejected".into());
            }
            let file_name = target
                .file_name()
                .ok_or_else(|| "empty target filename".to_owned())?;
            let candidate = canon_parent.join(file_name);
            if let Ok(meta) = fs::symlink_metadata(&candidate)
                && meta.file_type().is_symlink()
            {
                return Err("symlink target rejected".into());
            }
            candidate
        };
        if !resolved.starts_with(&canon_root) {
            return Err("path escapes remotefs root".into());
        }
        if Self::is_sensitive_denied(&resolved) {
            return Err("access to sensitive file denied".into());
        }
        Ok(resolved)
    }

    /// Resolve a deletion target WITHOUT following a symlink at the leaf component.
    fn resolve_delete_target_in_root(root_dir: &Path, rel_path: &str) -> Result<PathBuf, String> {
        let candidate = Self::resolve_safe_path_in_root(root_dir, rel_path, false)?;
        let canon_root =
            fs::canonicalize(root_dir).map_err(|e| format!("canonicalize remotefs root: {e}"))?;
        if candidate == canon_root {
            return Err("cannot delete remotefs root directory".into());
        }
        let meta =
            fs::symlink_metadata(&candidate).map_err(|e| format!("target not found: {e}"))?;
        if meta.file_type().is_symlink() {
            return Err("refusing to delete symlink target".into());
        }
        Ok(candidate)
    }

    pub fn compute_file_etag(path: &Path) -> Result<String, String> {
        let meta = fs::symlink_metadata(path).map_err(|e| format!("stat file for etag: {e}"))?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err("etag target is not a regular file".into());
        }
        if meta.len() > REMOTEFS_MAX_TRANSFER_BYTES {
            return Err(format!(
                "file exceeds {} byte etag/transfer cap",
                REMOTEFS_MAX_TRANSFER_BYTES
            ));
        }
        let mut opts = fs::OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = opts
            .open(path)
            .map_err(|e| format!("open file for etag: {e}"))?;
        let mut hasher = blake3::Hasher::new();
        let mut buf = [0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            let n = file
                .read(&mut buf)
                .map_err(|e| format!("read file for etag: {e}"))?;
            if n == 0 {
                break;
            }
            total = total.saturating_add(n as u64);
            if total > REMOTEFS_MAX_TRANSFER_BYTES {
                return Err("file grew past transfer cap during etag".into());
            }
            hasher.update(&buf[..n]);
        }
        Ok(hasher.finalize().to_hex().to_string())
    }

    pub fn handle_request_sync(&self, req: &RemoteFsRequestMsg) -> RemoteFsResponseMsg {
        Self::handle_request_for_root(&self.root_dir, self.allow_delete, req).0
    }

    fn handle_request_for_root(
        root_dir: &Path,
        allow_delete: bool,
        req: &RemoteFsRequestMsg,
    ) -> (RemoteFsResponseMsg, Option<PendingRemoteFsTransfer>) {
        let op =
            RemoteFsOpProto::try_from(req.op).unwrap_or(RemoteFsOpProto::RemoteFsOpUnspecified);
        match op {
            RemoteFsOpProto::RemoteFsOpList => {
                match Self::resolve_safe_path_in_root(root_dir, &req.rel_path, true) {
                    Ok(dir) => match fs::read_dir(&dir) {
                        Ok(rd) => {
                            let canon_root = fs::canonicalize(root_dir)
                                .unwrap_or_else(|_| root_dir.to_path_buf());
                            let mut entries = Vec::new();
                            for item in rd.flatten().take(REMOTEFS_MAX_LIST_ENTRIES) {
                                let path = item.path();
                                let Ok(meta) = fs::symlink_metadata(&path) else {
                                    continue;
                                };
                                if meta.file_type().is_symlink() || Self::is_sensitive_denied(&path)
                                {
                                    continue;
                                }
                                let rel = path
                                    .strip_prefix(&canon_root)
                                    .ok()
                                    .and_then(|p| p.to_str())
                                    .unwrap_or("")
                                    .replace('\\', "/");
                                let mtime = meta
                                    .modified()
                                    .ok()
                                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                                    .map(|d| d.as_secs())
                                    .unwrap_or(0);
                                let etag = if meta.is_file()
                                    && meta.len() <= REMOTEFS_LIST_ETAG_MAX_BYTES
                                {
                                    Self::compute_file_etag(&path).unwrap_or_default()
                                } else {
                                    String::new()
                                };
                                entries.push(RemoteFsEntryProto {
                                    name: item.file_name().to_string_lossy().into_owned(),
                                    rel_path: rel,
                                    is_dir: meta.is_dir(),
                                    size_bytes: meta.len(),
                                    modified_unix_secs: mtime,
                                    etag,
                                });
                            }
                            (
                                RemoteFsResponseMsg {
                                    request_id: req.request_id,
                                    ok: true,
                                    error: String::new(),
                                    entries,
                                    bulk_transfer_token: Bytes::new(),
                                    etag: String::new(),
                                },
                                None,
                            )
                        }
                        Err(e) => (
                            Self::err_resp(req.request_id, format!("list dir failed: {e}")),
                            None,
                        ),
                    },
                    Err(e) => (Self::err_resp(req.request_id, e), None),
                }
            }
            RemoteFsOpProto::RemoteFsOpStat => {
                match Self::resolve_safe_path_in_root(root_dir, &req.rel_path, true) {
                    Ok(path) => match fs::symlink_metadata(&path) {
                        Ok(meta) => {
                            let etag = if meta.is_file() {
                                Self::compute_file_etag(&path).unwrap_or_default()
                            } else {
                                String::new()
                            };
                            let mtime = meta
                                .modified()
                                .ok()
                                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                                .map(|d| d.as_secs())
                                .unwrap_or(0);
                            let entry = RemoteFsEntryProto {
                                name: path
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_default(),
                                rel_path: req.rel_path.clone(),
                                is_dir: meta.is_dir(),
                                size_bytes: meta.len(),
                                modified_unix_secs: mtime,
                                etag: etag.clone(),
                            };
                            (
                                RemoteFsResponseMsg {
                                    request_id: req.request_id,
                                    ok: true,
                                    error: String::new(),
                                    entries: vec![entry],
                                    bulk_transfer_token: Bytes::new(),
                                    etag,
                                },
                                None,
                            )
                        }
                        Err(e) => (
                            Self::err_resp(req.request_id, format!("stat failed: {e}")),
                            None,
                        ),
                    },
                    Err(e) => (Self::err_resp(req.request_id, e), None),
                }
            }
            RemoteFsOpProto::RemoteFsOpOpenWrite => {
                if req.write_size_bytes > REMOTEFS_MAX_TRANSFER_BYTES {
                    return (
                        Self::err_resp(
                            req.request_id,
                            format!(
                                "write_size_bytes exceeds {} byte limit",
                                REMOTEFS_MAX_TRANSFER_BYTES
                            ),
                        ),
                        None,
                    );
                }
                match Self::resolve_safe_path_in_root(root_dir, &req.rel_path, false) {
                    Ok(path) => {
                        if let Ok(meta) = fs::symlink_metadata(&path) {
                            if meta.is_dir() {
                                return (
                                    Self::err_resp(
                                        req.request_id,
                                        "cannot overwrite a directory".into(),
                                    ),
                                    None,
                                );
                            }
                            if !req.expected_etag.is_empty() {
                                match Self::compute_file_etag(&path) {
                                    Ok(cur) if cur != req.expected_etag => {
                                        return (
                                            Self::err_resp(
                                                req.request_id,
                                                format!(
                                                    "optimistic etag conflict: expected {}, current {cur}",
                                                    req.expected_etag
                                                ),
                                            ),
                                            None,
                                        );
                                    }
                                    Err(e) => return (Self::err_resp(req.request_id, e), None),
                                    _ => {}
                                }
                            }
                        }
                        let max_bytes = if req.write_size_bytes == 0 {
                            REMOTEFS_MAX_TRANSFER_BYTES
                        } else {
                            req.write_size_bytes.min(REMOTEFS_MAX_TRANSFER_BYTES)
                        };
                        (
                            RemoteFsResponseMsg {
                                request_id: req.request_id,
                                ok: true,
                                error: String::new(),
                                entries: Vec::new(),
                                bulk_transfer_token: Bytes::new(),
                                etag: req.expected_etag.clone(),
                            },
                            Some(PendingRemoteFsTransfer::Write {
                                path,
                                expected_etag: req.expected_etag.clone(),
                                max_bytes,
                                created_at: Instant::now(),
                            }),
                        )
                    }
                    Err(e) => (Self::err_resp(req.request_id, e), None),
                }
            }
            RemoteFsOpProto::RemoteFsOpOpenRead => {
                if req.rel_path.trim().is_empty() {
                    return (
                        Self::err_resp(req.request_id, "rel_path cannot be empty".into()),
                        None,
                    );
                }
                match Self::resolve_safe_path_in_root(root_dir, &req.rel_path, true) {
                    Ok(path) => match fs::symlink_metadata(&path) {
                        Ok(meta) if meta.is_file() && meta.len() <= REMOTEFS_MAX_TRANSFER_BYTES => {
                            let etag = match Self::compute_file_etag(&path) {
                                Ok(t) => t,
                                Err(e) => return (Self::err_resp(req.request_id, e), None),
                            };
                            (
                                RemoteFsResponseMsg {
                                    request_id: req.request_id,
                                    ok: true,
                                    error: String::new(),
                                    entries: Vec::new(),
                                    bulk_transfer_token: Bytes::new(),
                                    etag,
                                },
                                Some(PendingRemoteFsTransfer::Read {
                                    path,
                                    expected_len: meta.len(),
                                    created_at: Instant::now(),
                                }),
                            )
                        }
                        Ok(meta) if !meta.is_file() => (
                            Self::err_resp(
                                req.request_id,
                                "open_read target is not a regular file".into(),
                            ),
                            None,
                        ),
                        Ok(_) => (
                            Self::err_resp(
                                req.request_id,
                                "open_read target exceeds 64 MiB limit".into(),
                            ),
                            None,
                        ),
                        Err(e) => (
                            Self::err_resp(req.request_id, format!("open_read stat failed: {e}")),
                            None,
                        ),
                    },
                    Err(e) => (Self::err_resp(req.request_id, e), None),
                }
            }
            RemoteFsOpProto::RemoteFsOpMkdir => {
                match Self::resolve_safe_path_in_root(root_dir, &req.rel_path, false) {
                    Ok(path) => match fs::create_dir(&path) {
                        Ok(()) => (
                            RemoteFsResponseMsg {
                                request_id: req.request_id,
                                ok: true,
                                error: String::new(),
                                entries: Vec::new(),
                                bulk_transfer_token: Bytes::new(),
                                etag: String::new(),
                            },
                            None,
                        ),
                        Err(e) => (
                            Self::err_resp(req.request_id, format!("mkdir failed: {e}")),
                            None,
                        ),
                    },
                    Err(e) => (Self::err_resp(req.request_id, e), None),
                }
            }
            RemoteFsOpProto::RemoteFsOpDelete => {
                if !allow_delete {
                    return (
                        Self::err_resp(
                            req.request_id,
                            "remote delete is disabled by host policy".into(),
                        ),
                        None,
                    );
                }
                match Self::resolve_delete_target_in_root(root_dir, &req.rel_path) {
                    Ok(path) => {
                        let res = if path.is_dir() {
                            fs::remove_dir(&path)
                        } else {
                            fs::remove_file(&path)
                        };
                        match res {
                            Ok(()) => (
                                RemoteFsResponseMsg {
                                    request_id: req.request_id,
                                    ok: true,
                                    error: String::new(),
                                    entries: Vec::new(),
                                    bulk_transfer_token: Bytes::new(),
                                    etag: String::new(),
                                },
                                None,
                            ),
                            Err(e) => (
                                Self::err_resp(req.request_id, format!("delete failed: {e}")),
                                None,
                            ),
                        }
                    }
                    Err(e) => (Self::err_resp(req.request_id, e), None),
                }
            }
            RemoteFsOpProto::RemoteFsOpUnspecified => (
                Self::err_resp(req.request_id, "unspecified remotefs op".into()),
                None,
            ),
        }
    }

    fn err_resp(request_id: u64, error: String) -> RemoteFsResponseMsg {
        RemoteFsResponseMsg {
            request_id,
            ok: false,
            error,
            entries: Vec::new(),
            bulk_transfer_token: Bytes::new(),
            etag: String::new(),
        }
    }
}

#[async_trait]
impl PeerPlugin for RemoteFsPlugin {
    fn id(&self) -> &'static str {
        PLUGIN_ID_REMOTEFS
    }

    fn is_allowed(&self, acl: &PerPeerAcl) -> bool {
        acl.allow_remote_fs
    }

    async fn on_peer_disconnected(&self, _ctx: &PluginContext, peer_id: DeviceId) {
        self.pending_transfers
            .lock()
            .unwrap()
            .retain(|(pid, _), _| *pid != peer_id);
    }

    async fn on_message(
        &self,
        ctx: &PluginContext,
        peer_id: DeviceId,
        envelope: PluginEnvelope,
    ) -> Result<(), PluginError> {
        if envelope.msg_type != MSG_REMOTEFS_REQUEST {
            return Ok(());
        }
        let req = RemoteFsRequestMsg::decode(envelope.payload)
            .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
        let root_dir = self.root_dir.clone();
        let allow_delete = self.allow_delete;
        let req_clone = req.clone();
        let (mut resp, pending_opt) = tokio::task::spawn_blocking(move || {
            Self::handle_request_for_root(&root_dir, allow_delete, &req_clone)
        })
        .await
        .map_err(|e| PluginError::InvalidPayload(format!("remotefs blocking task failed: {e}")))?;

        if resp.ok
            && let Some(pending) = pending_opt
        {
            let (kind, max_bytes) = match &pending {
                PendingRemoteFsTransfer::Read { expected_len, .. } => (
                    BulkStreamKindProto::BulkStreamKindRemoteFsRead,
                    *expected_len,
                ),
                PendingRemoteFsTransfer::Write { max_bytes, .. } => {
                    (BulkStreamKindProto::BulkStreamKindRemoteFsWrite, *max_bytes)
                }
            };
            let item_key = req.rel_path.trim().to_owned();
            let quota_ok = {
                let mut map = self.pending_transfers.lock().unwrap();
                let now = Instant::now();
                map.retain(|_, v| now.duration_since(v.created_at()) <= REMOTEFS_PENDING_TTL);
                map.keys().filter(|(pid, _)| *pid == peer_id).count()
                    < REMOTEFS_MAX_PENDING_PER_PEER
            };
            if !quota_ok {
                resp = Self::err_resp(req.request_id, "too many pending remotefs transfers".into());
            } else {
                match ctx.issue_bulk_token(
                    peer_id,
                    PLUGIN_ID_REMOTEFS,
                    kind,
                    &item_key,
                    max_bytes,
                    0,
                ) {
                    Ok(token) => {
                        self.pending_transfers
                            .lock()
                            .unwrap()
                            .insert((peer_id, item_key), pending);
                        resp.bulk_transfer_token = Bytes::copy_from_slice(&token);
                    }
                    Err(e) => {
                        resp = Self::err_resp(req.request_id, e.to_string());
                    }
                }
            }
        }
        let _ = ctx
            .send_message(
                peer_id,
                PLUGIN_ID_REMOTEFS,
                MSG_REMOTEFS_RESPONSE,
                envelope.msg_seq,
                &resp,
            )
            .await?;
        Ok(())
    }

    async fn on_bulk_stream(
        &self,
        _ctx: &PluginContext,
        peer_id: DeviceId,
        meta: BulkStreamMeta,
        mut stream: BoxedBulkStream,
    ) -> Result<(), PluginError> {
        let transfer = self
            .pending_transfers
            .lock()
            .unwrap()
            .remove(&(peer_id, meta.item_id.clone()))
            .ok_or_else(|| {
                PluginError::SecurityRejected(format!(
                    "no pending remotefs bulk authorization for '{}'",
                    meta.item_id
                ))
            })?;

        match (BulkStreamKindProto::try_from(meta.kind).ok(), transfer) {
            (
                Some(BulkStreamKindProto::BulkStreamKindRemoteFsRead),
                PendingRemoteFsTransfer::Read {
                    path, expected_len, ..
                },
            ) => {
                // Re-verify canonical ancestry & sensitive denylist immediately before opening
                // to eliminate TOCTOU directory-swap attacks between OpenRead and Bulk transfer.
                let root_for_check = self.root_dir.clone();
                let path_for_check = path.clone();
                tokio::task::spawn_blocking(move || -> Result<(), PluginError> {
                    let canon_root = fs::canonicalize(&root_for_check).map_err(|e| {
                        PluginError::SecurityRejected(format!("root check failed: {e}"))
                    })?;
                    let parent = path_for_check.parent().ok_or_else(|| {
                        PluginError::SecurityRejected("missing parent dir".into())
                    })?;
                    let canon_parent = fs::canonicalize(parent).map_err(|e| {
                        PluginError::SecurityRejected(format!("parent check failed: {e}"))
                    })?;
                    if !canon_parent.starts_with(&canon_root) {
                        return Err(PluginError::SecurityRejected(
                            "read target parent escaped remotefs root".into(),
                        ));
                    }
                    let file_name = path_for_check
                        .file_name()
                        .ok_or_else(|| PluginError::SecurityRejected("missing file name".into()))?;
                    let rechecked = canon_parent.join(file_name);
                    if Self::is_sensitive_denied(&rechecked) {
                        return Err(PluginError::SecurityRejected(
                            "read target is a sensitive file".into(),
                        ));
                    }
                    let meta = fs::symlink_metadata(&rechecked).map_err(|e| {
                        PluginError::InvalidPayload(format!("stat target failed: {e}"))
                    })?;
                    if meta.file_type().is_symlink() || meta.is_dir() {
                        return Err(PluginError::SecurityRejected(
                            "refusing to read symlink or directory".into(),
                        ));
                    }
                    Ok(())
                })
                .await
                .map_err(|e| {
                    PluginError::InvalidPayload(format!("read recheck join failed: {e}"))
                })??;

                let mut opts = tokio::fs::OpenOptions::new();
                opts.read(true);
                #[cfg(unix)]
                {
                    opts.custom_flags(libc::O_NOFOLLOW);
                }
                let mut file = opts.open(&path).await?;
                let mut buf = vec![0u8; 64 * 1024];
                let mut remaining = expected_len;
                while remaining > 0 {
                    let to_read = remaining.min(buf.len() as u64) as usize;
                    let n = file.read(&mut buf[..to_read]).await?;
                    if n == 0 {
                        break;
                    }
                    tokio::time::timeout(REMOTEFS_BULK_IO_TIMEOUT, stream.write_all(&buf[..n]))
                        .await
                        .map_err(|_| {
                            PluginError::InvalidPayload("remotefs bulk read write timed out".into())
                        })??;
                    remaining -= n as u64;
                }
                stream.flush().await?;
                stream.shutdown().await?;
                Ok(())
            }
            (
                Some(BulkStreamKindProto::BulkStreamKindRemoteFsWrite),
                PendingRemoteFsTransfer::Write {
                    path,
                    expected_etag,
                    max_bytes,
                    ..
                },
            ) => {
                let effective_limit = max_bytes
                    .min(meta.max_bytes)
                    .min(REMOTEFS_MAX_TRANSFER_BYTES);
                if meta.total_bytes > effective_limit {
                    return Err(PluginError::SecurityRejected(
                        "remotefs write payload exceeds authorized max_bytes".into(),
                    ));
                }
                let parent = path
                    .parent()
                    .ok_or_else(|| PluginError::SecurityRejected("missing parent dir".into()))?;
                let mut rand_bytes = [0u8; 8];
                rand::rngs::OsRng.fill_bytes(&mut rand_bytes);
                let suffix = u64::from_be_bytes(rand_bytes);
                let tmp_path = parent.join(format!(".prismlink-rfs-{suffix:016x}.tmp"));

                let mut opts = tokio::fs::OpenOptions::new();
                opts.write(true).create_new(true);
                #[cfg(unix)]
                {
                    opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
                }
                let write_res: Result<(), PluginError> = async {
                    let mut tmp_file = opts.open(&tmp_path).await?;
                    let mut buf = vec![0u8; 64 * 1024];
                    let mut received = 0u64;
                    let expected_total = meta.total_bytes;
                    while received < expected_total {
                        let to_read = (expected_total - received).min(buf.len() as u64) as usize;
                        let n = tokio::time::timeout(
                            REMOTEFS_BULK_IO_TIMEOUT,
                            stream.read(&mut buf[..to_read]),
                        )
                        .await
                        .map_err(|_| {
                            PluginError::InvalidPayload("remotefs bulk write read timed out".into())
                        })??;
                        if n == 0 {
                            break;
                        }
                        tmp_file.write_all(&buf[..n]).await?;
                        received = received.saturating_add(n as u64);
                        if received > effective_limit {
                            return Err(PluginError::SecurityRejected(
                                "remotefs write exceeded max_bytes".into(),
                            ));
                        }
                    }
                    if received != expected_total {
                        return Err(PluginError::InvalidPayload(format!(
                            "remotefs write truncated ({received}/{expected_total})"
                        )));
                    }
                    tmp_file.sync_all().await?;
                    drop(tmp_file);

                    // Re-verify canonical parent ancestry, sensitive denylist, non-symlink leaf,
                    // and optimistic etag immediately before atomic rename (eliminates TOCTOU).
                    let root_for_check = self.root_dir.clone();
                    let target_for_check = path.clone();
                    let expected_etag_clone = expected_etag.clone();
                    tokio::task::spawn_blocking(move || -> Result<(), PluginError> {
                        let canon_root = fs::canonicalize(&root_for_check).map_err(|e| {
                            PluginError::SecurityRejected(format!("root check failed: {e}"))
                        })?;
                        let parent = target_for_check.parent().ok_or_else(|| {
                            PluginError::SecurityRejected("missing parent dir".into())
                        })?;
                        let canon_parent = fs::canonicalize(parent).map_err(|e| {
                            PluginError::SecurityRejected(format!("parent check failed: {e}"))
                        })?;
                        if !canon_parent.starts_with(&canon_root) {
                            return Err(PluginError::SecurityRejected(
                                "write target parent escaped remotefs root".into(),
                            ));
                        }
                        let file_name = target_for_check.file_name().ok_or_else(|| {
                            PluginError::SecurityRejected("missing file name".into())
                        })?;
                        let rechecked = canon_parent.join(file_name);
                        if Self::is_sensitive_denied(&rechecked) {
                            return Err(PluginError::SecurityRejected(
                                "refusing to overwrite sensitive file".into(),
                            ));
                        }
                        if let Ok(meta) = fs::symlink_metadata(&rechecked) {
                            if meta.file_type().is_symlink() || meta.is_dir() {
                                return Err(PluginError::SecurityRejected(
                                    "refusing to overwrite symlink or directory".into(),
                                ));
                            }
                            if !expected_etag_clone.is_empty() {
                                let cur = Self::compute_file_etag(&rechecked)
                                    .map_err(PluginError::InvalidPayload)?;
                                if cur != expected_etag_clone {
                                    return Err(PluginError::SecurityRejected(format!(
                                        "optimistic etag conflict on commit: expected {expected_etag_clone}, current {cur}"
                                    )));
                                }
                            }
                        }
                        Ok(())
                    })
                    .await
                    .map_err(|e| {
                        PluginError::InvalidPayload(format!("etag commit check failed: {e}"))
                    })??;

                    tokio::fs::rename(&tmp_path, &path).await?;
                    Ok(())
                }
                .await;

                if let Err(e) = write_res {
                    let _ = tokio::fs::remove_file(&tmp_path).await;
                    return Err(e);
                }
                Ok(())
            }
            _ => Err(PluginError::SecurityRejected(
                "mismatched remotefs bulk stream kind".into(),
            )),
        }
    }
}

// ============================================================================
// P1 Extension 8: ext.commands (Strictly Local Static Whitelist, Zero Shell Eval)
// ============================================================================

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhitelistedCommandDef {
    pub command_id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    /// Exact executable path/name invoked via `Command::new(program)` — NEVER passed to `sh -c`.
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct CommandsTomlFile {
    #[serde(default)]
    commands: Vec<WhitelistedCommandDef>,
}

#[derive(Debug, Clone, Default)]
pub struct CommandWhitelist {
    entries: BTreeMap<String, WhitelistedCommandDef>,
}

impl CommandWhitelist {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load_from_path(path: &Path) -> Result<Self, PluginError> {
        if !path.exists() {
            return Ok(Self::new());
        }
        let meta = fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            return Err(PluginError::SecurityRejected(
                "commands.toml must be a regular non-symlink file".into(),
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = meta.permissions().mode();
            if (mode & 0o022) != 0 {
                return Err(PluginError::SecurityRejected(format!(
                    "refusing group/world-writable commands.toml (mode {:o})",
                    mode & 0o777
                )));
            }
        }
        let raw = fs::read_to_string(path)?;
        Self::from_toml_str(&raw)
    }

    pub fn from_toml_str(raw: &str) -> Result<Self, PluginError> {
        let parsed: CommandsTomlFile = toml::from_str(raw)
            .map_err(|e| PluginError::Config(format!("invalid commands.toml: {e}")))?;
        let mut map = BTreeMap::new();
        for cmd in parsed.commands {
            if is_valid_command_id(&cmd.command_id) && !cmd.program.trim().is_empty() {
                map.insert(cmd.command_id.clone(), cmd);
            }
        }
        Ok(Self { entries: map })
    }

    pub fn insert(&mut self, def: WhitelistedCommandDef) -> Result<(), PluginError> {
        if !is_valid_command_id(&def.command_id) {
            return Err(PluginError::SecurityRejected(format!(
                "invalid command_id '{}'",
                def.command_id
            )));
        }
        if def.program.trim().is_empty() {
            return Err(PluginError::InvalidPayload("empty command program".into()));
        }
        self.entries.insert(def.command_id.clone(), def);
        Ok(())
    }

    pub fn get(&self, command_id: &str) -> Option<&WhitelistedCommandDef> {
        if !is_valid_command_id(command_id) {
            return None;
        }
        self.entries.get(command_id)
    }

    pub fn list(&self) -> Vec<WhitelistedCommandDef> {
        self.entries.values().cloned().collect()
    }
}

pub fn is_valid_command_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

pub struct RemoteCommandsPlugin {
    whitelist: RwLock<CommandWhitelist>,
    exec_sem: Arc<Semaphore>,
}

impl RemoteCommandsPlugin {
    pub fn new(whitelist: CommandWhitelist) -> Self {
        Self {
            whitelist: RwLock::new(whitelist),
            exec_sem: Arc::new(Semaphore::new(COMMAND_MAX_CONCURRENT)),
        }
    }

    pub fn load_or_empty(commands_toml: &Path) -> Self {
        let wl = CommandWhitelist::load_from_path(commands_toml).unwrap_or_default();
        Self::new(wl)
    }

    pub fn whitelist_snapshot(&self) -> Vec<WhitelistedCommandDef> {
        self.whitelist.read().unwrap().list()
    }

    pub async fn execute_invoke(&self, req: &RemoteCommandInvokeMsg) -> RemoteCommandResultMsg {
        let def = self.whitelist.read().unwrap().get(&req.command_id).cloned();
        let Some(def) = def else {
            return RemoteCommandResultMsg {
                request_id: req.request_id,
                accepted: false,
                exit_code: -1,
                summary: format!(
                    "command_id '{}' is not in local commands.toml whitelist",
                    req.command_id
                ),
            };
        };
        if req.dry_run {
            return RemoteCommandResultMsg {
                request_id: req.request_id,
                accepted: true,
                exit_code: 0,
                summary: format!("dry_run accepted: {} ({})", def.command_id, def.label),
            };
        }
        let Ok(_permit) = self.exec_sem.clone().try_acquire_owned() else {
            return RemoteCommandResultMsg {
                request_id: req.request_id,
                accepted: false,
                exit_code: -1,
                summary: "too many concurrent whitelisted commands running".into(),
            };
        };
        let mut child = match tokio::process::Command::new(&def.program)
            .args(&def.args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                return RemoteCommandResultMsg {
                    request_id: req.request_id,
                    accepted: false,
                    exit_code: -1,
                    summary: format!("failed to spawn whitelisted command: {e}"),
                };
            }
        };

        let stdout_pipe = child.stdout.take();
        let exec_fut = async move {
            let mut stdout_buf = Vec::new();
            if let Some(out) = stdout_pipe {
                let mut bounded = out.take(COMMAND_MAX_STDOUT_BYTES);
                let _ = bounded.read_to_end(&mut stdout_buf).await;
            }
            let status = child.wait().await;
            (status, stdout_buf)
        };

        match tokio::time::timeout(COMMAND_EXEC_TIMEOUT, exec_fut).await {
            Ok((Ok(status), stdout_buf)) => RemoteCommandResultMsg {
                request_id: req.request_id,
                accepted: status.success(),
                exit_code: status.code().unwrap_or(-1),
                summary: String::from_utf8_lossy(&stdout_buf)
                    .chars()
                    .take(256)
                    .collect(),
            },
            Ok((Err(e), _)) => RemoteCommandResultMsg {
                request_id: req.request_id,
                accepted: false,
                exit_code: -1,
                summary: format!("whitelisted command wait failed: {e}"),
            },
            Err(_) => RemoteCommandResultMsg {
                request_id: req.request_id,
                accepted: false,
                exit_code: -1,
                summary: "whitelisted command timed out after 15s".into(),
            },
        }
    }
}

#[async_trait]
impl PeerPlugin for RemoteCommandsPlugin {
    fn id(&self) -> &'static str {
        PLUGIN_ID_COMMANDS
    }

    fn is_allowed(&self, acl: &PerPeerAcl) -> bool {
        acl.allow_remote_commands
    }

    async fn on_message(
        &self,
        ctx: &PluginContext,
        peer_id: DeviceId,
        envelope: PluginEnvelope,
    ) -> Result<(), PluginError> {
        match envelope.msg_type {
            MSG_COMMANDS_LIST_REQ => {
                let list = RemoteCommandListMsg {
                    commands: self
                        .whitelist_snapshot()
                        .into_iter()
                        .map(|c| RemoteCommandEntryProto {
                            command_id: c.command_id,
                            label: c.label,
                            description: c.description,
                        })
                        .collect(),
                };
                let _ = ctx
                    .send_message(
                        peer_id,
                        PLUGIN_ID_COMMANDS,
                        MSG_COMMANDS_LIST_RESP,
                        envelope.msg_seq,
                        &list,
                    )
                    .await?;
                Ok(())
            }
            MSG_COMMANDS_INVOKE => {
                let req = RemoteCommandInvokeMsg::decode(envelope.payload)
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                let res = self.execute_invoke(&req).await;
                let _ = ctx
                    .send_message(
                        peer_id,
                        PLUGIN_ID_COMMANDS,
                        MSG_COMMANDS_RESULT,
                        envelope.msg_seq,
                        &res,
                    )
                    .await?;
                Ok(())
            }
            _ => Ok(()),
        }
    }
}
