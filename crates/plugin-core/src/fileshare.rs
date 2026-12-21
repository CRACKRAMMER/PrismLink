//! P0 Plugin 3 (`core.fileshare`): High-speed parallel `prismlink-bulk/2` file & folder sharing
//! (SHA-256 verification, `.part` resumable transfers, rate limiting) + safe URL / plain-text sharing.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use prismlink_media_common::{
    FILE_TRANSFER_CHUNK_BYTES, FileRatePacer, allocate_non_clobbering_path, sanitize_relative_dir,
    sanitize_transfer_filename, sha256_file,
};
use prismlink_net::BoxedBulkStream;
use prismlink_protocol::DeviceId;
use prismlink_protocol::proto::{
    BulkStreamHeader, BulkStreamKindProto, FileShareAcceptMsg, FileShareOfferMsg,
    FileShareProgressMsg, PluginEnvelope, ShareUrlOrTextAckMsg, ShareUrlOrTextMsg,
};
use prost::Message;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::oneshot;

use crate::{BulkStreamMeta, PeerPlugin, PerPeerAcl, PluginContext, PluginError, PluginUiEvent};

pub const PLUGIN_ID_FILESHARE: &str = "core.fileshare";
pub const MSG_FILE_SHARE_OFFER: u32 = 1;
pub const MSG_FILE_SHARE_ACCEPT: u32 = 2;
pub const MSG_FILE_SHARE_PROGRESS: u32 = 3;
pub const MSG_SHARE_URL_OR_TEXT: u32 = 4;
pub const MSG_SHARE_URL_OR_TEXT_ACK: u32 = 5;

const MAX_FILE_SHARE_BYTES: u64 = 16 * 1024 * 1024 * 1024;
const MAX_PENDING_OFFERS_PER_PEER: usize = 32;
const PENDING_OFFER_TTL: Duration = Duration::from_secs(120);
const MAX_SHARED_TEXT_BYTES: usize = 64 * 1024;
const BULK_CHUNK_IO_TIMEOUT: Duration = Duration::from_secs(60);

/// Strict URL scheme allowlist preventing `file://`, `javascript:`, `ms-msdt:`, `data:`,
/// shell metacharacter, or control-character injection before opening a peer-shared URL.
pub fn validate_share_url(raw: &str) -> Result<String, PluginError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 4096 {
        return Err(PluginError::SecurityRejected(
            "shared URL is empty or exceeds 4096 chars".into(),
        ));
    }
    if trimmed.chars().any(|c| {
        c.is_control() || c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '<' | '>' | '`')
    }) {
        return Err(PluginError::SecurityRejected(
            "shared URL contains disallowed control, quote, or shell characters".into(),
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    let rest = if let Some(r) = lower.strip_prefix("https://") {
        r
    } else if let Some(r) = lower.strip_prefix("http://") {
        r
    } else {
        return Err(PluginError::SecurityRejected(format!(
            "blocked non-http(s) URL scheme in '{trimmed}'"
        )));
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.starts_with('.') || authority.contains('@') {
        return Err(PluginError::SecurityRejected(
            "shared URL has invalid or credential-bearing authority".into(),
        ));
    }
    Ok(trimmed.to_owned())
}

/// Returns `true` if `url` targets loopback or link-local metadata endpoints that MUST NOT
/// be auto-opened in the user's browser on behalf of a remote peer.
fn is_loopback_or_link_local_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    let rest = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"))
        .unwrap_or("");
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = if let Some(stripped) = authority.strip_prefix('[') {
        stripped.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    if host == "localhost" || host.ends_with(".localhost") || host == "0.0.0.0" {
        return true;
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => {
                v4.is_loopback() || v4.is_link_local() || v4.is_unspecified()
            }
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback()
                    || v6.is_unspecified()
                    || (v6.segments()[0] & 0xffc0) == 0xfe80
                    || v6
                        .to_ipv4_mapped()
                        .is_some_and(|v4| v4.is_loopback() || v4.is_link_local())
            }
        };
    }
    false
}

fn effective_rate_limit_mbps(local_mbps: u32, peer_mbps: u32) -> u32 {
    match (local_mbps, peer_mbps) {
        (0, p) => p,
        (l, 0) => l,
        (l, p) => l.min(p),
    }
}

fn mbps_to_pacer(rate_mbps: u32) -> Option<FileRatePacer> {
    if rate_mbps == 0 {
        None
    } else {
        Some(FileRatePacer::new_mb_per_sec((rate_mbps / 8).max(1)))
    }
}

/// Platform hook invoked when a peer shares a safe `http(s)` URL or plain-text snippet.
#[async_trait]
pub trait UrlShareHandler: Send + Sync {
    async fn handle_shared_url(&self, from_peer: DeviceId, url: &str, auto_open: bool) -> bool;
    async fn handle_shared_text(&self, from_peer: DeviceId, text: &str, title: &str);
}

pub struct NoopUrlShareHandler;

#[async_trait]
impl UrlShareHandler for NoopUrlShareHandler {
    async fn handle_shared_url(&self, _from_peer: DeviceId, _url: &str, _auto_open: bool) -> bool {
        false
    }
    async fn handle_shared_text(&self, _from_peer: DeviceId, _text: &str, _title: &str) {}
}

#[derive(Debug, Clone)]
struct PendingIncomingFile {
    transfer_id: u64,
    filename: String,
    relative_dir: Option<String>,
    total_bytes: u64,
    expected_sha256: [u8; 32],
    resume_offset: u64,
    part_path: PathBuf,
    rate_limit_mbps: u32,
    created_at: Instant,
}

struct OutboundAcceptGuard<'a> {
    map: &'a Mutex<HashMap<(DeviceId, u64), oneshot::Sender<FileShareAcceptMsg>>>,
    key: (DeviceId, u64),
}

impl Drop for OutboundAcceptGuard<'_> {
    fn drop(&mut self) {
        self.map.lock().unwrap().remove(&self.key);
    }
}

struct ActivePartPathGuard<'a> {
    set: &'a Mutex<HashSet<PathBuf>>,
    path: PathBuf,
}

impl Drop for ActivePartPathGuard<'_> {
    fn drop(&mut self) {
        self.set.lock().unwrap().remove(&self.path);
    }
}

pub struct FileSharePlugin {
    save_dir: PathBuf,
    rate_limit_mbps: u32,
    next_transfer_id: AtomicU64,
    incoming_offers: Mutex<HashMap<(DeviceId, u64), PendingIncomingFile>>,
    outbound_accepts: Mutex<HashMap<(DeviceId, u64), oneshot::Sender<FileShareAcceptMsg>>>,
    active_part_paths: Mutex<HashSet<PathBuf>>,
    url_handler: Arc<dyn UrlShareHandler>,
}

impl FileSharePlugin {
    pub fn new(
        save_dir: PathBuf,
        rate_limit_mbps: u32,
        url_handler: Arc<dyn UrlShareHandler>,
    ) -> Result<Self, PluginError> {
        std::fs::create_dir_all(&save_dir)?;
        let canon_save_dir = std::fs::canonicalize(&save_dir)?;
        Ok(Self {
            save_dir: canon_save_dir,
            rate_limit_mbps,
            next_transfer_id: AtomicU64::new(1),
            incoming_offers: Mutex::new(HashMap::new()),
            outbound_accepts: Mutex::new(HashMap::new()),
            active_part_paths: Mutex::new(HashSet::new()),
            url_handler,
        })
    }

    /// Resolve and create a subdirectory under `self.save_dir` while refusing any symlink component
    /// or canonical escape outside `self.save_dir`.
    fn ensure_safe_target_dir(&self, rel_dir: Option<&str>) -> Result<PathBuf, PluginError> {
        let mut cur = self.save_dir.clone();
        if let Some(rel) = rel_dir {
            for comp in Path::new(rel).components() {
                let Component::Normal(seg) = comp else {
                    return Err(PluginError::SecurityRejected(
                        "non-normal path component in relative_dir".into(),
                    ));
                };
                cur.push(seg);
                match std::fs::symlink_metadata(&cur) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() || !meta.is_dir() {
                            return Err(PluginError::SecurityRejected(
                                "refusing symlink or non-directory inside save_dir".into(),
                            ));
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        std::fs::create_dir(&cur)?;
                    }
                    Err(e) => return Err(PluginError::Io(e)),
                }
            }
        }
        let canon = std::fs::canonicalize(&cur)?;
        if !canon.starts_with(&self.save_dir) {
            return Err(PluginError::SecurityRejected(
                "resolved file share directory escapes save_dir".into(),
            ));
        }
        Ok(canon)
    }

    /// Send a file over an isolated parallel `prismlink-bulk/2` stream (supporting resume + SHA-256).
    pub async fn send_file_to_peer(
        &self,
        ctx: &PluginContext,
        peer_id: DeviceId,
        file_path: &Path,
        relative_dir: Option<&str>,
        batch_index: u32,
        batch_total: u32,
    ) -> Result<u64, PluginError> {
        let filename = file_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| PluginError::InvalidPayload("invalid file path".into()))?;
        let safe_name =
            sanitize_transfer_filename(filename).map_err(PluginError::SecurityRejected)?;
        let safe_dir = match relative_dir {
            Some(dir) if !dir.trim().is_empty() => sanitize_relative_dir(dir)
                .map_err(PluginError::SecurityRejected)?
                .to_string_lossy()
                .replace('\\', "/"),
            _ => String::new(),
        };
        let meta = tokio::fs::metadata(file_path).await?;
        let total_bytes = meta.len();
        if total_bytes > MAX_FILE_SHARE_BYTES {
            return Err(PluginError::SecurityRejected(
                "file exceeds 16 GiB transfer limit".into(),
            ));
        }
        let hash_path = file_path.to_path_buf();
        let sha256 = tokio::task::spawn_blocking(move || sha256_file(&hash_path))
            .await
            .map_err(|e| PluginError::InvalidPayload(format!("sha256 task failed: {e}")))?
            .map_err(PluginError::Io)?;

        let transfer_id = self.next_transfer_id.fetch_add(1, Ordering::AcqRel);
        let (tx, rx) = oneshot::channel();
        self.outbound_accepts
            .lock()
            .unwrap()
            .insert((peer_id, transfer_id), tx);
        let _accept_guard = OutboundAcceptGuard {
            map: &self.outbound_accepts,
            key: (peer_id, transfer_id),
        };

        let offer = FileShareOfferMsg {
            transfer_id,
            filename: safe_name.clone(),
            relative_dir: safe_dir,
            total_bytes,
            sha256: Bytes::copy_from_slice(&sha256),
            resume_offset: 0,
            batch_total_files: batch_total.max(1),
            batch_index,
        };
        ctx.send_message(
            peer_id,
            PLUGIN_ID_FILESHARE,
            MSG_FILE_SHARE_OFFER,
            0,
            &offer,
        )
        .await?;

        let accept = match tokio::time::timeout(Duration::from_secs(15), rx).await {
            Ok(Ok(a)) => a,
            _ => {
                return Err(PluginError::InvalidPayload(
                    "timed out waiting for FileShareAccept".into(),
                ));
            }
        };
        drop(_accept_guard);
        if !accept.accepted || accept.transfer_token.len() != 32 {
            return Err(PluginError::SecurityRejected(format!(
                "file transfer rejected: {}",
                accept.reason
            )));
        }

        let resume_offset = accept.accepted_resume_offset.min(total_bytes);
        let header = BulkStreamHeader {
            transfer_token: accept.transfer_token,
            plugin_id: PLUGIN_ID_FILESHARE.into(),
            kind: BulkStreamKindProto::BulkStreamKindFileUpload as i32,
            item_id: transfer_id.to_string(),
            offset: resume_offset,
            total_bytes,
            content_hash: Bytes::copy_from_slice(&sha256),
        };
        let (mut stream, _ack) = ctx.open_bulk_stream(peer_id, header).await?;

        let mut file = tokio::fs::File::open(file_path).await?;
        if resume_offset > 0 {
            file.seek(std::io::SeekFrom::Start(resume_offset)).await?;
        }
        let rate_mbps = effective_rate_limit_mbps(self.rate_limit_mbps, accept.rate_limit_mbps);
        let mut pacer = mbps_to_pacer(rate_mbps);
        let mut buf = vec![0u8; FILE_TRANSFER_CHUNK_BYTES];
        let mut sent = resume_offset;

        loop {
            let n = file.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            tokio::time::timeout(BULK_CHUNK_IO_TIMEOUT, stream.write_all(&buf[..n]))
                .await
                .map_err(|_| PluginError::InvalidPayload("file bulk write timed out".into()))??;
            sent = sent.saturating_add(n as u64);
            if let Some(ref mut p) = pacer {
                let wait = p.reserve(n, Instant::now());
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                }
            }
        }
        stream.flush().await?;
        stream.shutdown().await?;

        ctx.emit_ui_event(PluginUiEvent::FileShareProgress {
            device_id: peer_id.to_string(),
            transfer_id,
            filename: safe_name,
            bytes_transferred: sent,
            total_bytes,
            completed: true,
            // Receiver sends authoritative `MSG_FILE_SHARE_PROGRESS` with `verified: true` after SHA-256 check.
            verified: false,
            error: None,
        });
        Ok(transfer_id)
    }

    /// Share a validated `http(s)` URL or plain-text snippet with a peer.
    pub async fn share_url_or_text(
        &self,
        ctx: &PluginContext,
        peer_id: DeviceId,
        is_url: bool,
        content: &str,
        title: &str,
        auto_open_requested: bool,
    ) -> Result<String, PluginError> {
        let normalized_content = if is_url {
            validate_share_url(content)?
        } else {
            if content.len() > MAX_SHARED_TEXT_BYTES {
                return Err(PluginError::InvalidPayload(
                    "shared plain text exceeds 64 KiB cap".into(),
                ));
            }
            content.to_owned()
        };
        let share_id = format!(
            "sh-{}",
            self.next_transfer_id.fetch_add(1, Ordering::AcqRel)
        );
        let msg = ShareUrlOrTextMsg {
            share_id: share_id.clone(),
            is_url,
            content: normalized_content,
            title: title.chars().take(128).collect(),
            auto_open_requested,
        };
        ctx.send_message(peer_id, PLUGIN_ID_FILESHARE, MSG_SHARE_URL_OR_TEXT, 0, &msg)
            .await?;
        Ok(share_id)
    }

    fn compute_resume_part_path(
        &self,
        safe_name: &str,
        sha256: &[u8; 32],
        rel_dir: Option<&str>,
    ) -> Result<PathBuf, PluginError> {
        let dir = self.ensure_safe_target_dir(rel_dir)?;
        let hex8 = format!(
            "{:02x}{:02x}{:02x}{:02x}",
            sha256[0], sha256[1], sha256[2], sha256[3]
        );
        Ok(dir.join(format!(".prismlink-resume-{hex8}-{safe_name}.part")))
    }
}

/// Atomically move `part_path` to a non-clobbering final path inside `target_dir` using `hard_link`
/// + `remove_file` to avoid TOCTOU overwrite races between concurrent file transfers.
async fn finalize_non_clobbering_part(
    part_path: &Path,
    target_dir: &Path,
    safe_filename: &str,
) -> Result<PathBuf, std::io::Error> {
    let base_path = Path::new(safe_filename);
    let stem = base_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = base_path.extension().and_then(|e| e.to_str());

    for attempt in 0u32..1000 {
        let candidate_name = if attempt == 0 {
            safe_filename.to_owned()
        } else if let Some(e) = ext {
            format!("{stem} ({attempt}).{e}")
        } else {
            format!("{stem} ({attempt})")
        };
        let candidate = target_dir.join(candidate_name);
        match tokio::fs::hard_link(part_path, &candidate).await {
            Ok(()) => {
                let _ = tokio::fs::remove_file(part_path).await;
                return Ok(candidate);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => {
                // Fallback for filesystems without hard-link support
                let fallback = allocate_non_clobbering_path(target_dir, safe_filename);
                tokio::fs::rename(part_path, &fallback).await?;
                return Ok(fallback);
            }
        }
    }
    let fallback = allocate_non_clobbering_path(target_dir, safe_filename);
    tokio::fs::rename(part_path, &fallback).await?;
    Ok(fallback)
}

#[async_trait]
impl PeerPlugin for FileSharePlugin {
    fn id(&self) -> &'static str {
        PLUGIN_ID_FILESHARE
    }

    fn is_allowed(&self, acl: &PerPeerAcl) -> bool {
        acl.allow_file_share
    }

    async fn on_peer_disconnected(&self, _ctx: &PluginContext, peer_id: DeviceId) {
        self.incoming_offers
            .lock()
            .unwrap()
            .retain(|(pid, _), _| *pid != peer_id);
        self.outbound_accepts
            .lock()
            .unwrap()
            .retain(|(pid, _), _| *pid != peer_id);
    }

    async fn on_message(
        &self,
        ctx: &PluginContext,
        peer_id: DeviceId,
        env: PluginEnvelope,
    ) -> Result<(), PluginError> {
        match env.msg_type {
            MSG_FILE_SHARE_OFFER => {
                let offer = FileShareOfferMsg::decode(env.payload.as_ref())
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                if offer.sha256.len() != 32 {
                    return Err(PluginError::InvalidPayload(
                        "FileShareOffer missing 32-byte SHA-256".into(),
                    ));
                }
                if offer.total_bytes > MAX_FILE_SHARE_BYTES {
                    let reject = FileShareAcceptMsg {
                        transfer_id: offer.transfer_id,
                        accepted: false,
                        transfer_token: Bytes::new(),
                        accepted_resume_offset: 0,
                        rate_limit_mbps: 0,
                        reason: "file exceeds 16 GiB cap".into(),
                    };
                    ctx.send_message(
                        peer_id,
                        PLUGIN_ID_FILESHARE,
                        MSG_FILE_SHARE_ACCEPT,
                        env.msg_seq,
                        &reject,
                    )
                    .await?;
                    return Ok(());
                }
                let mut sha = [0u8; 32];
                sha.copy_from_slice(&offer.sha256);
                let safe_name = sanitize_transfer_filename(&offer.filename)
                    .map_err(PluginError::SecurityRejected)?;
                let safe_dir = if offer.relative_dir.trim().is_empty() {
                    None
                } else {
                    Some(
                        sanitize_relative_dir(&offer.relative_dir)
                            .map_err(PluginError::SecurityRejected)?
                            .to_string_lossy()
                            .replace('\\', "/"),
                    )
                };
                let part_path =
                    self.compute_resume_part_path(&safe_name, &sha, safe_dir.as_deref())?;
                let resume_offset = std::fs::symlink_metadata(&part_path)
                    .ok()
                    .filter(|m| {
                        !m.file_type().is_symlink() && m.is_file() && m.len() <= offer.total_bytes
                    })
                    .map(|m| m.len())
                    .unwrap_or(0);

                // Prune expired offers and enforce per-peer pending quota
                let quota_exceeded = {
                    let mut offers = self.incoming_offers.lock().unwrap();
                    let now = Instant::now();
                    offers.retain(|_, v| now.duration_since(v.created_at) <= PENDING_OFFER_TTL);
                    offers.keys().filter(|(pid, _)| *pid == peer_id).count()
                        >= MAX_PENDING_OFFERS_PER_PEER
                };
                if quota_exceeded {
                    let reject = FileShareAcceptMsg {
                        transfer_id: offer.transfer_id,
                        accepted: false,
                        transfer_token: Bytes::new(),
                        accepted_resume_offset: 0,
                        rate_limit_mbps: 0,
                        reason: "too many concurrent pending file offers".into(),
                    };
                    ctx.send_message(
                        peer_id,
                        PLUGIN_ID_FILESHARE,
                        MSG_FILE_SHARE_ACCEPT,
                        env.msg_seq,
                        &reject,
                    )
                    .await?;
                    return Ok(());
                }

                let tok = match ctx.issue_bulk_token(
                    peer_id,
                    PLUGIN_ID_FILESHARE,
                    BulkStreamKindProto::BulkStreamKindFileUpload,
                    &offer.transfer_id.to_string(),
                    offer.total_bytes,
                    self.rate_limit_mbps,
                ) {
                    Ok(t) => t,
                    Err(e) => {
                        let reject = FileShareAcceptMsg {
                            transfer_id: offer.transfer_id,
                            accepted: false,
                            transfer_token: Bytes::new(),
                            accepted_resume_offset: 0,
                            rate_limit_mbps: 0,
                            reason: e.to_string(),
                        };
                        ctx.send_message(
                            peer_id,
                            PLUGIN_ID_FILESHARE,
                            MSG_FILE_SHARE_ACCEPT,
                            env.msg_seq,
                            &reject,
                        )
                        .await?;
                        return Ok(());
                    }
                };
                self.incoming_offers.lock().unwrap().insert(
                    (peer_id, offer.transfer_id),
                    PendingIncomingFile {
                        transfer_id: offer.transfer_id,
                        filename: safe_name,
                        relative_dir: safe_dir,
                        total_bytes: offer.total_bytes,
                        expected_sha256: sha,
                        resume_offset,
                        part_path,
                        rate_limit_mbps: self.rate_limit_mbps,
                        created_at: Instant::now(),
                    },
                );

                let accept = FileShareAcceptMsg {
                    transfer_id: offer.transfer_id,
                    accepted: true,
                    transfer_token: Bytes::copy_from_slice(&tok),
                    accepted_resume_offset: resume_offset,
                    rate_limit_mbps: self.rate_limit_mbps,
                    reason: String::new(),
                };
                ctx.send_message(
                    peer_id,
                    PLUGIN_ID_FILESHARE,
                    MSG_FILE_SHARE_ACCEPT,
                    env.msg_seq,
                    &accept,
                )
                .await?;
                Ok(())
            }
            MSG_FILE_SHARE_ACCEPT => {
                let accept = FileShareAcceptMsg::decode(env.payload.as_ref())
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                if let Some(tx) = self
                    .outbound_accepts
                    .lock()
                    .unwrap()
                    .remove(&(peer_id, accept.transfer_id))
                {
                    let _ = tx.send(accept);
                }
                Ok(())
            }
            MSG_FILE_SHARE_PROGRESS => {
                let prog = FileShareProgressMsg::decode(env.payload.as_ref())
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                ctx.emit_ui_event(PluginUiEvent::FileShareProgress {
                    device_id: peer_id.to_string(),
                    transfer_id: prog.transfer_id,
                    filename: prog.saved_path.chars().take(256).collect(),
                    bytes_transferred: prog.bytes_transferred,
                    total_bytes: prog.total_bytes,
                    completed: prog.completed,
                    verified: prog.verified,
                    error: (!prog.error.is_empty()).then_some(prog.error),
                });
                Ok(())
            }
            MSG_SHARE_URL_OR_TEXT => {
                let msg = ShareUrlOrTextMsg::decode(env.payload.as_ref())
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                let title: String = msg.title.chars().take(128).collect();
                let (accepted, opened, reason) = if msg.is_url {
                    match validate_share_url(&msg.content) {
                        Ok(safe_url) => {
                            let allow_auto_open = msg.auto_open_requested
                                && !is_loopback_or_link_local_url(&safe_url);
                            let opened = self
                                .url_handler
                                .handle_shared_url(peer_id, &safe_url, allow_auto_open)
                                .await;
                            ctx.emit_ui_event(PluginUiEvent::UrlOrTextShared {
                                from_device_id: peer_id.to_string(),
                                share_id: msg.share_id.clone(),
                                is_url: true,
                                content: safe_url,
                                title,
                                opened,
                            });
                            (true, opened, String::new())
                        }
                        Err(e) => (false, false, e.to_string()),
                    }
                } else if msg.content.len() > MAX_SHARED_TEXT_BYTES {
                    (
                        false,
                        false,
                        "shared plain text exceeds 64 KiB cap".to_owned(),
                    )
                } else {
                    self.url_handler
                        .handle_shared_text(peer_id, &msg.content, &title)
                        .await;
                    ctx.emit_ui_event(PluginUiEvent::UrlOrTextShared {
                        from_device_id: peer_id.to_string(),
                        share_id: msg.share_id.clone(),
                        is_url: false,
                        content: msg.content,
                        title,
                        opened: false,
                    });
                    (true, false, String::new())
                };
                let ack = ShareUrlOrTextAckMsg {
                    share_id: msg.share_id,
                    accepted,
                    opened,
                    reason,
                };
                ctx.send_message(
                    peer_id,
                    PLUGIN_ID_FILESHARE,
                    MSG_SHARE_URL_OR_TEXT_ACK,
                    env.msg_seq,
                    &ack,
                )
                .await?;
                Ok(())
            }
            MSG_SHARE_URL_OR_TEXT_ACK => {
                let _ack = ShareUrlOrTextAckMsg::decode(env.payload.as_ref())
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                Ok(())
            }
            other => Err(PluginError::InvalidPayload(format!(
                "unknown core.fileshare msg_type {other}"
            ))),
        }
    }

    async fn on_bulk_stream(
        &self,
        ctx: &PluginContext,
        peer_id: DeviceId,
        meta: BulkStreamMeta,
        mut stream: BoxedBulkStream,
    ) -> Result<(), PluginError> {
        if meta.kind != BulkStreamKindProto::BulkStreamKindFileUpload as i32 {
            return Err(PluginError::SecurityRejected(
                "unexpected bulk stream kind for core.fileshare".into(),
            ));
        }
        let transfer_id: u64 = meta.item_id.parse().map_err(|_| {
            PluginError::InvalidPayload(format!("invalid transfer_id '{}'", meta.item_id))
        })?;
        let pending = self
            .incoming_offers
            .lock()
            .unwrap()
            .remove(&(peer_id, transfer_id))
            .ok_or_else(|| {
                PluginError::InvalidPayload(format!("no pending file offer for id {transfer_id}"))
            })?;

        // Serialize access to the same `.part` file across concurrent transfers
        {
            let mut active = self.active_part_paths.lock().unwrap();
            if !active.insert(pending.part_path.clone()) {
                return Err(PluginError::SecurityRejected(
                    "concurrent write to the same resume .part file rejected".into(),
                ));
            }
        }
        let _part_guard = ActivePartPathGuard {
            set: &self.active_part_paths,
            path: pending.part_path.clone(),
        };

        let mut open_opts = tokio::fs::OpenOptions::new();
        open_opts
            .create(true)
            .truncate(false)
            .read(true)
            .write(true);
        #[cfg(unix)]
        {
            open_opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = open_opts.open(&pending.part_path).await?;

        // Hash any resumed prefix first so full SHA-256 verification covers the entire file
        let mut hasher = Sha256::new();
        let mut received: u64 = 0;
        let resume_prefix = pending.resume_offset.min(meta.offset);
        if resume_prefix > 0 {
            let mut prefix_buf = vec![0u8; FILE_TRANSFER_CHUNK_BYTES];
            let mut left = resume_prefix;
            while left > 0 {
                let to_read = left.min(prefix_buf.len() as u64) as usize;
                let n = file.read(&mut prefix_buf[..to_read]).await?;
                if n == 0 {
                    break;
                }
                hasher.update(&prefix_buf[..n]);
                received += n as u64;
                left -= n as u64;
            }
        }
        if received != meta.offset {
            return Err(PluginError::SecurityRejected(format!(
                "bulk upload resume offset mismatch: header {} != local prefix {received}",
                meta.offset
            )));
        }
        file.set_len(received).await?;
        file.seek(std::io::SeekFrom::Start(received)).await?;

        let mut pacer = mbps_to_pacer(pending.rate_limit_mbps);
        let mut buf = vec![0u8; FILE_TRANSFER_CHUNK_BYTES];
        while received < pending.total_bytes {
            let to_read = (pending.total_bytes - received).min(buf.len() as u64) as usize;
            let n = tokio::time::timeout(BULK_CHUNK_IO_TIMEOUT, stream.read(&mut buf[..to_read]))
                .await
                .map_err(|_| PluginError::InvalidPayload("file bulk read timed out".into()))??;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n]).await?;
            hasher.update(&buf[..n]);
            received += n as u64;
            if let Some(ref mut p) = pacer {
                let wait = p.reserve(n, Instant::now());
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                }
            }
        }
        file.flush().await?;
        drop(file);

        let digest: [u8; 32] = hasher.finalize().into();
        let verified = received == pending.total_bytes && digest == pending.expected_sha256;
        let (safe_saved_rel, error_msg) = if verified {
            let target_dir = self.ensure_safe_target_dir(pending.relative_dir.as_deref())?;
            let final_path =
                finalize_non_clobbering_part(&pending.part_path, &target_dir, &pending.filename)
                    .await?;
            let final_name = final_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| pending.filename.clone());
            let rel = match &pending.relative_dir {
                Some(dir) if !dir.is_empty() => format!("{dir}/{final_name}"),
                _ => final_name,
            };
            (rel, String::new())
        } else {
            // If all bytes arrived yet SHA-256 failed, remove the poisoned `.part` so retries start clean.
            if received >= pending.total_bytes {
                let _ = tokio::fs::remove_file(&pending.part_path).await;
            }
            (
                String::new(),
                format!(
                    "SHA-256 verification or byte count failed ({received}/{})",
                    pending.total_bytes
                ),
            )
        };

        let prog = FileShareProgressMsg {
            transfer_id: pending.transfer_id,
            bytes_transferred: received,
            total_bytes: pending.total_bytes,
            completed: true,
            verified,
            saved_path: safe_saved_rel,
            error: error_msg.clone(),
        };
        let _ = ctx
            .send_message(
                peer_id,
                PLUGIN_ID_FILESHARE,
                MSG_FILE_SHARE_PROGRESS,
                0,
                &prog,
            )
            .await;
        ctx.emit_ui_event(PluginUiEvent::FileShareProgress {
            device_id: peer_id.to_string(),
            transfer_id: pending.transfer_id,
            filename: pending.filename,
            bytes_transferred: received,
            total_bytes: pending.total_bytes,
            completed: true,
            verified,
            error: (!error_msg.is_empty()).then_some(error_msg),
        });
        Ok(())
    }
}
