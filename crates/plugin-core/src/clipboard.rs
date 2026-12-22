//! P0 Plugin 2 (`core.clipboard`): Clipboard V2 persistent cross-device clipboard stream,
//! image normalization & <=256px <15KB thumbnails, 50-item history, local LRU disk cache,
//! parallel `prismlink-bulk/2` original payload fetch, and mandatory 4-platform sensitive filtering.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use prismlink_media_common::{
    CLIPBOARD_DEFAULT_LRU_MAX_BYTES, CLIPBOARD_INLINE_TEXT_MAX_BYTES,
    CLIPBOARD_THUMBNAIL_MAX_BYTES, ClipboardHistoryItem, ClipboardImageLruCache, ClipboardItemKind,
    ClipboardOsMetadata, ClipboardV2History, LocalClipboardV2Ingest, RemoteClipboardApplyAction,
    blake3_hash_bytes, is_sensitive_clipboard_metadata, is_sensitive_prismlink_payload,
    normalize_clipboard_image, validate_blob_id, validate_clipboard_png_bytes,
};
use prismlink_net::BoxedBulkStream;
use prismlink_protocol::DeviceId;
use prismlink_protocol::proto::{
    BulkStreamHeader, BulkStreamKindProto, ClipboardBlobGrantMsg, ClipboardBlobRequestMsg,
    ClipboardItemKindProto, ClipboardV2SyncMsg, PluginEnvelope,
};
use prost::Message;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::oneshot;
use tracing::debug;

use crate::{
    BulkStreamMeta, PeerPlugin, PerPeerAcl, PluginContext, PluginError, PluginUiEvent,
    hex_encode_32, now_unix_ms,
};

pub const PLUGIN_ID_CLIPBOARD: &str = "core.clipboard";
pub const MSG_CLIPBOARD_V2_SYNC: u32 = 1;
pub const MSG_CLIPBOARD_BLOB_REQUEST: u32 = 2;
pub const MSG_CLIPBOARD_BLOB_GRANT: u32 = 3;

const CLIPBOARD_MAX_BLOB_BYTES: u64 = 64 * 1024 * 1024;
const CLIPBOARD_BULK_READ_TIMEOUT: Duration = Duration::from_secs(30);

struct PendingGrantGuard<'a> {
    map: &'a Mutex<HashMap<(DeviceId, String), oneshot::Sender<ClipboardBlobGrantMsg>>>,
    key: (DeviceId, String),
}

impl Drop for PendingGrantGuard<'_> {
    fn drop(&mut self) {
        self.map.lock().unwrap().remove(&self.key);
    }
}

/// Platform hook allowing `ClipboardPlugin` to apply accepted non-sensitive content to the OS clipboard.
#[async_trait]
pub trait OsClipboardApplier: Send + Sync {
    async fn apply_text(&self, text: &str) -> Result<(), String>;
    async fn apply_image_png(&self, png_bytes: &[u8]) -> Result<(), String>;
}

pub struct NoopClipboardApplier;

#[async_trait]
impl OsClipboardApplier for NoopClipboardApplier {
    async fn apply_text(&self, _text: &str) -> Result<(), String> {
        Ok(())
    }
    async fn apply_image_png(&self, _png_bytes: &[u8]) -> Result<(), String> {
        Ok(())
    }
}

type ClipWatches = HashMap<(DeviceId, &'static str), tokio::sync::watch::Sender<()>>;
fn rule(kind: ClipboardItemKind, receive: bool) -> &'static str {
    match (kind == ClipboardItemKind::Image, receive) {
        (true, true) => "clipboard.receive.image",
        (true, false) => "clipboard.send.image",
        (false, true) => "clipboard.receive.text",
        (false, false) => "clipboard.send.text",
    }
}

pub struct ClipboardPlugin {
    watches: Mutex<ClipWatches>,
    /// Only content advertised by this node to this peer may be fetched.
    advertised: Mutex<HashMap<(DeviceId, String), ClipboardItemKind>>,
    history: Mutex<ClipboardV2History>,
    lru_cache: Mutex<ClipboardImageLruCache>,
    pending_grants: Mutex<HashMap<(DeviceId, String), oneshot::Sender<ClipboardBlobGrantMsg>>>,
    applier: Arc<dyn OsClipboardApplier>,
}

impl ClipboardPlugin {
    pub fn new(
        cache_dir: PathBuf,
        max_cache_bytes: u64,
        applier: Arc<dyn OsClipboardApplier>,
    ) -> Result<Self, PluginError> {
        let cap = if max_cache_bytes == 0 {
            CLIPBOARD_DEFAULT_LRU_MAX_BYTES
        } else {
            max_cache_bytes
        };
        let lru_cache = ClipboardImageLruCache::open(cache_dir, cap)?;
        Ok(Self {
            history: Mutex::new(ClipboardV2History::new()),
            advertised: Mutex::new(HashMap::new()),
            watches: Mutex::new(HashMap::new()),
            lru_cache: Mutex::new(lru_cache),
            pending_grants: Mutex::new(HashMap::new()),
            applier,
        })
    }

    fn watch(&self, id: DeviceId, key: &'static str) -> tokio::sync::watch::Receiver<()> {
        self.watches
            .lock()
            .unwrap()
            .entry((id, key))
            .or_insert_with(|| tokio::sync::watch::channel(()).0)
            .subscribe()
    }

    pub fn enforce_policy(&self, id: DeviceId, acl: &PerPeerAcl) {
        self.watches
            .lock()
            .unwrap()
            .retain(|(peer, key), _| *peer != id || acl.permits(key));
        self.advertised
            .lock()
            .unwrap()
            .retain(|(peer, _), kind| *peer != id || acl.permits(rule(*kind, false)));
    }

    fn outbound_rule(&self, id: DeviceId, blob: &str) -> Result<&'static str, PluginError> {
        self.advertised
            .lock()
            .unwrap()
            .get(&(id, blob.to_owned()))
            .map(|&k| rule(k, false))
            .ok_or_else(|| PluginError::AclDenied {
                plugin_id: PLUGIN_ID_CLIPBOARD.into(),
            })
    }

    pub fn history_snapshot(&self) -> Vec<ClipboardHistoryItem> {
        self.history.lock().unwrap().list()
    }

    pub fn get_cached_blob(&self, blob_id: &str) -> Option<Vec<u8>> {
        self.lru_cache.lock().unwrap().get(blob_id)
    }

    /// Suppress a locally copied sensitive string (pairing PIN, QR URI, or UI-copied share)
    /// for 10 seconds so the OS clipboard monitor neither queues nor broadcasts it to peers.
    pub fn suppress_local_text(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        let hash = blake3_hash_bytes(text.as_bytes());
        self.history.lock().unwrap().suppress_sensitive_hash(
            Instant::now(),
            hash,
            Duration::from_secs(10),
        );
    }

    /// Process a local OS text copy, enforcing mandatory sensitive-content filtering before queueing or syncing.
    pub async fn broadcast_local_text(
        &self,
        ctx: &PluginContext,
        text: &str,
        os_meta: &ClipboardOsMetadata,
    ) -> Result<LocalClipboardV2Ingest, PluginError> {
        if is_sensitive_clipboard_metadata(os_meta) || is_sensitive_prismlink_payload(text) {
            return Ok(LocalClipboardV2Ingest::RejectedSensitive);
        }
        let bytes = text.as_bytes();
        if bytes.len() as u64 > CLIPBOARD_MAX_BLOB_BYTES {
            return Err(PluginError::InvalidPayload(
                "clipboard text exceeds 64 MiB limit".into(),
            ));
        }
        let hash = blake3_hash_bytes(bytes);
        let item_id = format!("cb-{}", &hex_encode_32(&hash)[..16]);
        let is_inline = bytes.len() < CLIPBOARD_INLINE_TEXT_MAX_BYTES;
        let blob_id = (!is_inline).then(|| format!("txt-{}", &hex_encode_32(&hash)[..16]));

        let item = ClipboardHistoryItem {
            item_id,
            origin_device_id: ctx.local_device_id().to_string(),
            origin_device_name: ctx.local_device_name(),
            created_at_ms: now_unix_ms(),
            blake3_hash: hash,
            kind: ClipboardItemKind::Text,
            mime_type: "text/plain;charset=utf-8".into(),
            byte_len: bytes.len() as u64,
            inline_text: is_inline.then(|| text.to_owned()),
            preview_text: text.chars().take(200).collect(),
            thumbnail_bytes: Vec::new(),
            thumbnail_mime: String::new(),
            image_width: 0,
            image_height: 0,
            blob_id: blob_id.clone(),
            local_blob_ready: true,
        };

        let outcome = self
            .history
            .lock()
            .unwrap()
            .ingest_local(Instant::now(), os_meta, item);
        if let LocalClipboardV2Ingest::Accepted(ref accepted) = outcome {
            if let Some(ref bid) = blob_id {
                self.lru_cache.lock().unwrap().put(bid, bytes)?;
            }
            self.push_item_to_peers(ctx, accepted).await;
        }
        Ok(outcome)
    }

    /// Process a local OS image copy (BMP/CF_DIB/TIFF/JPEG/PNG), normalize to PNG + <=256px <15KB thumbnail,
    /// cache full PNG in local LRU disk cache, and broadcast ONLY metadata + thumbnail on the control plane.
    pub async fn broadcast_local_image(
        &self,
        ctx: &PluginContext,
        raw_image_bytes: &[u8],
        os_meta: &ClipboardOsMetadata,
    ) -> Result<LocalClipboardV2Ingest, PluginError> {
        if is_sensitive_clipboard_metadata(os_meta) {
            return Ok(LocalClipboardV2Ingest::RejectedSensitive);
        }
        let normalized =
            normalize_clipboard_image(raw_image_bytes).map_err(PluginError::InvalidPayload)?;
        if normalized.png_bytes.len() as u64 > CLIPBOARD_MAX_BLOB_BYTES {
            return Err(PluginError::InvalidPayload(
                "normalized clipboard image exceeds 64 MiB limit".into(),
            ));
        }
        let hash_hex = hex_encode_32(&normalized.blake3_hash);
        let item_id = format!("img-{}", &hash_hex[..16]);
        let blob_id = format!("blob-{}", &hash_hex[..16]);

        let item = ClipboardHistoryItem {
            item_id,
            origin_device_id: ctx.local_device_id().to_string(),
            origin_device_name: ctx.local_device_name(),
            created_at_ms: now_unix_ms(),
            blake3_hash: normalized.blake3_hash,
            kind: ClipboardItemKind::Image,
            mime_type: "image/png".into(),
            byte_len: normalized.png_bytes.len() as u64,
            inline_text: None,
            preview_text: format!("Image {}x{}", normalized.width, normalized.height),
            thumbnail_bytes: normalized.thumbnail_bytes,
            thumbnail_mime: normalized.thumbnail_mime,
            image_width: normalized.width,
            image_height: normalized.height,
            blob_id: Some(blob_id.clone()),
            local_blob_ready: true,
        };

        let outcome = self
            .history
            .lock()
            .unwrap()
            .ingest_local(Instant::now(), os_meta, item);
        if let LocalClipboardV2Ingest::Accepted(ref accepted) = outcome {
            self.lru_cache
                .lock()
                .unwrap()
                .put(&blob_id, &normalized.png_bytes)?;
            self.push_item_to_peers(ctx, accepted).await;
        }
        Ok(outcome)
    }

    /// Pull the full original image or `>=64KB` text blob from `peer_id` over a parallel `prismlink-bulk/2` stream,
    /// verify its BLAKE3 hash, store in local LRU disk cache, and optionally apply to the OS clipboard.
    pub async fn fetch_blob_from_peer(
        &self,
        ctx: &PluginContext,
        peer_id: DeviceId,
        item_id: &str,
        apply_to_os: bool,
    ) -> Result<Vec<u8>, PluginError> {
        let item = self
            .history
            .lock()
            .unwrap()
            .find_by_item_id(item_id)
            .cloned()
            .ok_or_else(|| {
                PluginError::InvalidPayload(format!("unknown clipboard item {item_id}"))
            })?;
        if item.origin_device_id != peer_id.to_string() {
            return Err(PluginError::SecurityRejected(
                "unexpected clipboard origin".into(),
            ));
        }
        let permission = rule(item.kind, true);
        let mut cancel = self.watch(peer_id, permission);
        ctx.require(peer_id, permission)?;
        tokio::select! {
            biased;
            _=cancel.changed()=>Err(PluginError::AclDenied{plugin_id:PLUGIN_ID_CLIPBOARD.into()}),
            res=self.fetch_authorized(ctx,peer_id,item,apply_to_os)=>res,
        }
    }

    async fn fetch_authorized(
        &self,
        ctx: &PluginContext,
        peer_id: DeviceId,
        item: ClipboardHistoryItem,
        apply_to_os: bool,
    ) -> Result<Vec<u8>, PluginError> {
        if let Some(text) = item.inline_text {
            if apply_to_os {
                self.history
                    .lock()
                    .unwrap()
                    .arm_remote_anti_loop(Instant::now(), item.blake3_hash);
                self.applier
                    .apply_text(&text)
                    .await
                    .map_err(PluginError::Config)?;
            }
            return Ok(text.into_bytes());
        }
        let blob_id = item.blob_id.clone().ok_or_else(|| {
            PluginError::InvalidPayload("clipboard item has no remote blob_id".into())
        })?;
        validate_blob_id(&blob_id).map_err(|e| PluginError::SecurityRejected(e.to_string()))?;
        if item.byte_len > CLIPBOARD_MAX_BLOB_BYTES {
            return Err(PluginError::SecurityRejected(
                "clipboard blob exceeds 64 MiB cap".into(),
            ));
        }

        let cached = { self.lru_cache.lock().unwrap().get(&blob_id) };
        if let Some(cached) = cached {
            if apply_to_os {
                self.history
                    .lock()
                    .unwrap()
                    .arm_remote_anti_loop(Instant::now(), item.blake3_hash);
                self.apply_bytes_to_os(item.kind, &cached).await?;
            }
            return Ok(cached);
        }

        let (tx, rx) = oneshot::channel();
        self.pending_grants
            .lock()
            .unwrap()
            .insert((peer_id, blob_id.clone()), tx);
        let _grant_guard = PendingGrantGuard {
            map: &self.pending_grants,
            key: (peer_id, blob_id.clone()),
        };

        let req = ClipboardBlobRequestMsg {
            blob_id: blob_id.clone(),
            item_id: item.item_id.clone(),
            max_bytes: item.byte_len.min(CLIPBOARD_MAX_BLOB_BYTES),
        };
        ctx.send_message(
            peer_id,
            PLUGIN_ID_CLIPBOARD,
            MSG_CLIPBOARD_BLOB_REQUEST,
            0,
            &req,
        )
        .await?;

        let grant = match tokio::time::timeout(Duration::from_secs(10), rx).await {
            Ok(Ok(g)) => g,
            _ => {
                return Err(PluginError::InvalidPayload(
                    "timed out waiting for ClipboardBlobGrant".into(),
                ));
            }
        };
        drop(_grant_guard);
        if !grant.granted || grant.transfer_token.len() != 32 {
            return Err(PluginError::SecurityRejected(format!(
                "clipboard blob grant denied: {}",
                grant.reason
            )));
        }
        if grant.total_bytes != item.byte_len || grant.total_bytes > CLIPBOARD_MAX_BLOB_BYTES {
            return Err(PluginError::SecurityRejected(
                "clipboard blob grant length mismatch or exceeds 64 MiB cap".into(),
            ));
        }

        let header = BulkStreamHeader {
            transfer_token: grant.transfer_token,
            plugin_id: PLUGIN_ID_CLIPBOARD.into(),
            kind: BulkStreamKindProto::BulkStreamKindClipboardBlobDownload as i32,
            item_id: blob_id.clone(),
            offset: 0,
            total_bytes: grant.total_bytes,
            content_hash: grant.blake3_hash.clone(),
        };
        let (stream, ack) = ctx.open_bulk_stream(peer_id, header).await?;
        if !ack.accepted
            || ack.total_bytes != grant.total_bytes
            || ack.total_bytes > CLIPBOARD_MAX_BLOB_BYTES
        {
            return Err(PluginError::SecurityRejected(
                "clipboard bulk ack rejected or length mismatch".into(),
            ));
        }

        // Stream incrementally without trusting upfront allocation sizes from the wire
        let expected_len = ack.total_bytes;
        let mut payload = Vec::with_capacity((expected_len as usize).min(64 * 1024));
        let mut bounded = stream.take(expected_len.saturating_add(1));
        tokio::time::timeout(
            CLIPBOARD_BULK_READ_TIMEOUT,
            bounded.read_to_end(&mut payload),
        )
        .await
        .map_err(|_| PluginError::InvalidPayload("clipboard bulk read timed out".into()))??;
        if payload.len() as u64 != expected_len {
            return Err(PluginError::SecurityRejected(format!(
                "clipboard blob length mismatch ({} != {expected_len})",
                payload.len()
            )));
        }

        let actual_hash = blake3_hash_bytes(&payload);
        if actual_hash != item.blake3_hash {
            return Err(PluginError::SecurityRejected(
                "fetched clipboard blob failed BLAKE3 integrity check".into(),
            ));
        }
        if item.kind == ClipboardItemKind::Image {
            validate_clipboard_png_bytes(&payload).map_err(PluginError::SecurityRejected)?;
        }

        ctx.require(peer_id, rule(item.kind, true))?;
        self.lru_cache.lock().unwrap().put(&blob_id, &payload)?;
        self.history.lock().unwrap().mark_blob_ready(&blob_id);
        if apply_to_os {
            self.history
                .lock()
                .unwrap()
                .arm_remote_anti_loop(Instant::now(), item.blake3_hash);
            self.apply_bytes_to_os(item.kind, &payload).await?;
        }
        Ok(payload)
    }

    async fn apply_bytes_to_os(
        &self,
        kind: ClipboardItemKind,
        bytes: &[u8],
    ) -> Result<(), PluginError> {
        match kind {
            ClipboardItemKind::Image => self.applier.apply_image_png(bytes).await,
            ClipboardItemKind::Text | ClipboardItemKind::RichText => {
                let text = std::str::from_utf8(bytes)
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                self.applier.apply_text(text).await
            }
        }
        .map_err(PluginError::Config)
    }

    async fn push_item_to_peers(&self, ctx: &PluginContext, item: &ClipboardHistoryItem) {
        let msg = item_to_proto(ctx.local_device_id(), item);
        for peer in ctx.list_connected_peers() {
            if ctx.peer_acl(&peer.device_id).is_some_and(|acl| {
                acl.permits(rule(item.kind, false))
                    && ctx.clipboard_link_allowed(peer.device_id, &acl)
            }) {
                if let Some(blob) = &item.blob_id {
                    let mut offers = self.advertised.lock().unwrap();
                    if offers.len() >= 1024 {
                        let history = self.history.lock().unwrap();
                        offers.retain(|(_, id), _| history.find_by_blob_id(id).is_some());
                        if offers.len() >= 1024 {
                            continue;
                        }
                    }
                    offers.insert((peer.device_id, blob.clone()), item.kind);
                }
                let _ = ctx
                    .send_message(
                        peer.device_id,
                        PLUGIN_ID_CLIPBOARD,
                        MSG_CLIPBOARD_V2_SYNC,
                        0,
                        &msg,
                    )
                    .await;
            }
        }
    }
}

#[async_trait]
impl PeerPlugin for ClipboardPlugin {
    fn id(&self) -> &'static str {
        PLUGIN_ID_CLIPBOARD
    }

    fn is_allowed(&self, acl: &PerPeerAcl) -> bool {
        acl.allows_plugin(PLUGIN_ID_CLIPBOARD)
    }

    async fn on_peer_disconnected(&self, _ctx: &PluginContext, peer_id: DeviceId) {
        self.enforce_policy(peer_id, &PerPeerAcl::default());
        self.pending_grants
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
            MSG_CLIPBOARD_V2_SYNC => {
                let msg = ClipboardV2SyncMsg::decode(env.payload.as_ref())
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                if msg.blake3_hash.len() != 32 {
                    return Err(PluginError::InvalidPayload(
                        "clipboard sync missing 32-byte blake3_hash".into(),
                    ));
                }
                if msg.thumbnail_bytes.len() > CLIPBOARD_THUMBNAIL_MAX_BYTES {
                    return Err(PluginError::InvalidPayload(
                        "clipboard thumbnail exceeds 15 KiB cap".into(),
                    ));
                }
                if !msg.blob_id.is_empty() {
                    validate_blob_id(&msg.blob_id)
                        .map_err(|e| PluginError::SecurityRejected(e.to_string()))?;
                }
                let mut hash = [0u8; 32];
                hash.copy_from_slice(&msg.blake3_hash);
                let kind = match ClipboardItemKindProto::try_from(msg.kind)
                    .unwrap_or(ClipboardItemKindProto::ClipboardItemKindText)
                {
                    ClipboardItemKindProto::ClipboardItemKindImage => ClipboardItemKind::Image,
                    ClipboardItemKindProto::ClipboardItemKindRichText => {
                        ClipboardItemKind::RichText
                    }
                    ClipboardItemKindProto::ClipboardItemKindText => ClipboardItemKind::Text,
                };
                ctx.require(peer_id, rule(kind, true))?;
                if kind == ClipboardItemKind::Image && !msg.inline_payload.is_empty() {
                    return Err(PluginError::InvalidPayload(
                        "inline image not supported".into(),
                    ));
                }
                let inline_text = if !msg.inline_payload.is_empty() {
                    if msg.inline_payload.len() >= CLIPBOARD_INLINE_TEXT_MAX_BYTES {
                        return Err(PluginError::InvalidPayload(
                            "clipboard inline payload exceeds 64 KiB cap".into(),
                        ));
                    }
                    if blake3_hash_bytes(&msg.inline_payload) != hash {
                        return Err(PluginError::SecurityRejected(
                            "clipboard inline payload failed BLAKE3 integrity check".into(),
                        ));
                    }
                    String::from_utf8(msg.inline_payload.to_vec()).ok()
                } else {
                    None
                };
                let blob_id = (!msg.blob_id.is_empty()).then(|| msg.blob_id.clone());
                let item = ClipboardHistoryItem {
                    item_id: msg.item_id.chars().take(128).collect(),
                    origin_device_id: peer_id.to_string(),
                    origin_device_name: msg.origin_device_name.chars().take(128).collect(),
                    created_at_ms: msg.created_at_ms,
                    blake3_hash: hash,
                    kind,
                    mime_type: msg.mime_type.chars().take(128).collect(),
                    byte_len: msg.byte_len,
                    inline_text: inline_text.clone(),
                    preview_text: msg.preview_text.chars().take(256).collect(),
                    thumbnail_bytes: msg.thumbnail_bytes.to_vec(),
                    thumbnail_mime: msg.thumbnail_mime.chars().take(64).collect(),
                    image_width: msg.image_width,
                    image_height: msg.image_height,
                    blob_id,
                    local_blob_ready: inline_text.is_some(),
                };

                let acl = ctx.peer_acl(&peer_id).unwrap_or_default();
                let via_relay = ctx.connected_peer(&peer_id).is_some_and(|p| p.via_relay);
                let action = self.history.lock().unwrap().ingest_remote(
                    Instant::now(),
                    item.clone(),
                    via_relay,
                    acl.clipboard_in_app_only,
                    acl.clipboard_auto_fetch_lan_mb,
                );

                if action == RemoteClipboardApplyAction::SuppressedDuplicate {
                    return Ok(());
                }

                let mut auto_applied = false;
                if action == RemoteClipboardApplyAction::ApplyInlineToOsClipboard
                    && let Some(ref text) = inline_text
                {
                    ctx.require(peer_id, rule(kind, true))?;
                    auto_applied = self.applier.apply_text(text).await.is_ok();
                } else if action == RemoteClipboardApplyAction::AutoFetchBulkAndApply
                    && item.blob_id.is_some()
                    && ctx.has_bulk_transport()
                    && ctx.connected_peer(&peer_id).is_some()
                {
                    match self
                        .fetch_blob_from_peer(ctx, peer_id, &item.item_id, false)
                        .await
                    {
                        Ok(payload) => {
                            let still_auto_apply = ctx.peer_acl(&peer_id).is_some_and(|a| {
                                !a.clipboard_in_app_only && a.permits(rule(item.kind, true))
                            });
                            if still_auto_apply {
                                self.history
                                    .lock()
                                    .unwrap()
                                    .arm_remote_anti_loop(Instant::now(), item.blake3_hash);
                                auto_applied =
                                    self.apply_bytes_to_os(item.kind, &payload).await.is_ok();
                            }
                        }
                        Err(err) => {
                            debug!(
                                %peer_id,
                                item_id = %item.item_id,
                                %err,
                                "LAN auto-fetch clipboard blob failed; item remains available for on-demand click fetch"
                            );
                        }
                    }
                }

                ctx.emit_ui_event(PluginUiEvent::ClipboardItemAdded {
                    item_id: item.item_id,
                    origin_device_id: item.origin_device_id,
                    origin_device_name: item.origin_device_name,
                    kind: match item.kind {
                        ClipboardItemKind::Text => "text".into(),
                        ClipboardItemKind::Image => "image".into(),
                        ClipboardItemKind::RichText => "rich_text".into(),
                    },
                    preview_text: item.preview_text,
                    has_thumbnail: !item.thumbnail_bytes.is_empty(),
                    byte_len: item.byte_len,
                    auto_applied_os: auto_applied,
                });
                Ok(())
            }
            MSG_CLIPBOARD_BLOB_REQUEST => {
                let req = ClipboardBlobRequestMsg::decode(env.payload.as_ref())
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                ctx.require(peer_id, self.outbound_rule(peer_id, &req.blob_id)?)?;
                let effective_cap = if req.max_bytes == 0 {
                    CLIPBOARD_MAX_BLOB_BYTES
                } else {
                    req.max_bytes.min(CLIPBOARD_MAX_BLOB_BYTES)
                };
                let bytes_opt = if validate_blob_id(&req.blob_id).is_ok() {
                    self.lru_cache.lock().unwrap().get(&req.blob_id)
                } else {
                    None
                };
                let grant = match bytes_opt {
                    Some(data) if (data.len() as u64) <= effective_cap => {
                        let hash = blake3_hash_bytes(&data);
                        match ctx.issue_bulk_token(
                            peer_id,
                            PLUGIN_ID_CLIPBOARD,
                            BulkStreamKindProto::BulkStreamKindClipboardBlobDownload,
                            &req.blob_id,
                            data.len() as u64,
                            0,
                        ) {
                            Ok(tok) => ClipboardBlobGrantMsg {
                                blob_id: req.blob_id,
                                granted: true,
                                transfer_token: Bytes::copy_from_slice(&tok),
                                total_bytes: data.len() as u64,
                                blake3_hash: Bytes::copy_from_slice(&hash),
                                mime_type: "application/octet-stream".into(),
                                reason: String::new(),
                            },
                            Err(e) => ClipboardBlobGrantMsg {
                                blob_id: req.blob_id,
                                granted: false,
                                transfer_token: Bytes::new(),
                                total_bytes: 0,
                                blake3_hash: Bytes::new(),
                                mime_type: String::new(),
                                reason: e.to_string(),
                            },
                        }
                    }
                    _ => ClipboardBlobGrantMsg {
                        blob_id: req.blob_id,
                        granted: false,
                        transfer_token: Bytes::new(),
                        total_bytes: 0,
                        blake3_hash: Bytes::new(),
                        mime_type: String::new(),
                        reason: "clipboard blob evicted, invalid, or exceeds requested cap".into(),
                    },
                };
                ctx.send_message(
                    peer_id,
                    PLUGIN_ID_CLIPBOARD,
                    MSG_CLIPBOARD_BLOB_GRANT,
                    env.msg_seq,
                    &grant,
                )
                .await?;
                Ok(())
            }
            MSG_CLIPBOARD_BLOB_GRANT => {
                let grant = ClipboardBlobGrantMsg::decode(env.payload.as_ref())
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                if let Some(tx) = self
                    .pending_grants
                    .lock()
                    .unwrap()
                    .remove(&(peer_id, grant.blob_id.clone()))
                {
                    let _ = tx.send(grant);
                }
                Ok(())
            }
            other => Err(PluginError::InvalidPayload(format!(
                "unknown core.clipboard msg_type {other}"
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
        if meta.kind != BulkStreamKindProto::BulkStreamKindClipboardBlobDownload as i32 {
            return Err(PluginError::SecurityRejected(
                "unexpected bulk stream kind for core.clipboard".into(),
            ));
        }
        validate_blob_id(&meta.item_id)
            .map_err(|e| PluginError::SecurityRejected(e.to_string()))?;
        let permission = self.outbound_rule(peer_id, &meta.item_id)?;
        let mut cancel = self.watch(peer_id, permission);
        ctx.require(peer_id, permission)?;
        let Some(data) = self.lru_cache.lock().unwrap().get(&meta.item_id) else {
            return Err(PluginError::InvalidPayload(format!(
                "clipboard blob '{}' unavailable for bulk download",
                meta.item_id
            )));
        };
        debug!(%peer_id, blob_id = %meta.item_id, bytes = data.len(), "streaming clipboard blob over prismlink-bulk/2");
        tokio::select! {
            biased;
            _=cancel.changed()=>return Err(PluginError::AclDenied{plugin_id:PLUGIN_ID_CLIPBOARD.into()}),
            res=stream.write_all(&data)=>res?,
        }
        stream.flush().await?;
        stream.shutdown().await?;
        Ok(())
    }
}

fn item_to_proto(origin: DeviceId, item: &ClipboardHistoryItem) -> ClipboardV2SyncMsg {
    let kind = match item.kind {
        ClipboardItemKind::Text => ClipboardItemKindProto::ClipboardItemKindText,
        ClipboardItemKind::Image => ClipboardItemKindProto::ClipboardItemKindImage,
        ClipboardItemKind::RichText => ClipboardItemKindProto::ClipboardItemKindRichText,
    };
    ClipboardV2SyncMsg {
        item_id: item.item_id.clone(),
        origin_device_id: Bytes::copy_from_slice(origin.as_bytes()),
        origin_device_name: item.origin_device_name.clone(),
        created_at_ms: item.created_at_ms,
        blake3_hash: Bytes::copy_from_slice(&item.blake3_hash),
        kind: kind as i32,
        mime_type: item.mime_type.clone(),
        byte_len: item.byte_len,
        inline_payload: item
            .inline_text
            .as_ref()
            .map(|s| Bytes::copy_from_slice(s.as_bytes()))
            .unwrap_or_default(),
        preview_text: item.preview_text.clone(),
        thumbnail_bytes: Bytes::copy_from_slice(&item.thumbnail_bytes),
        thumbnail_mime: item.thumbnail_mime.clone(),
        image_width: item.image_width,
        image_height: item.image_height,
        blob_id: item.blob_id.clone().unwrap_or_default(),
    }
}
