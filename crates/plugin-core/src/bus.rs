//! Unified `PeerPlugin` trait and `PluginBus` dispatcher enforcing fail-closed `PerPeerAcl`
//! checks on every inbound `PluginEnvelope` and `prismlink-bulk/2` stream.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use bytes::Bytes;
use prismlink_net::{BoxedBulkStream, BulkConnectTarget, BulkStreamTransport, BulkTokenRegistry};
use prismlink_protocol::proto::{
    BulkStreamAck, BulkStreamHeader, BulkStreamKindProto, PluginEnvelope,
};
use prismlink_protocol::{CONTROL_FRAME_MAX_POST_AUTH, DeviceId};
use prost::Message;
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use tracing::{debug, warn};

use crate::{DeviceTrustStore, PerPeerAcl, PluginError};

/// Metadata about a connected peer visible to plugins.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConnectedPeerInfo {
    pub device_id: DeviceId,
    pub display_name: String,
    pub platform_os: String,
    pub tcp_addr: SocketAddr,
    pub via_relay: bool,
    pub supported_plugins: Vec<String>,
    /// Monotonic connection generation ID assigned by `PeerControlManager` to prevent
    /// stale disconnect cleanup from evicting a newer live connection.
    #[serde(default)]
    pub conn_id: u64,
}

/// Metadata delivered to `PeerPlugin::on_bulk_stream` after ALPN + single-use token + ACL checks pass.
#[derive(Debug, Clone)]
pub struct BulkStreamMeta {
    pub plugin_id: String,
    pub item_id: String,
    pub kind: i32,
    pub offset: u64,
    pub total_bytes: u64,
    pub max_bytes: u64,
    pub content_hash: Bytes,
    pub rate_limit_mbps: u32,
}

/// High-level collaboration events emitted by plugins for Desktop UI (Tauri IPC), Android UI, or logs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PluginUiEvent {
    PeerConnected {
        device_id: String,
        display_name: String,
        platform_os: String,
        via_relay: bool,
    },
    PeerDisconnected {
        device_id: String,
    },
    TelemetryUpdated {
        device_id: String,
        battery_percent: u8,
        is_charging: bool,
        network_type: String,
        remote_host_ready: bool,
        android_host_tier: String,
        screen_locked: bool,
    },
    RingRequested {
        from_device_id: String,
        duration_secs: u32,
        pattern: String,
        stop: bool,
    },
    ClipboardItemAdded {
        item_id: String,
        origin_device_id: String,
        origin_device_name: String,
        kind: String,
        preview_text: String,
        has_thumbnail: bool,
        byte_len: u64,
        auto_applied_os: bool,
    },
    FileShareProgress {
        device_id: String,
        transfer_id: u64,
        filename: String,
        bytes_transferred: u64,
        total_bytes: u64,
        completed: bool,
        verified: bool,
        error: Option<String>,
    },
    UrlOrTextShared {
        from_device_id: String,
        share_id: String,
        is_url: bool,
        content: String,
        title: String,
        opened: bool,
    },
    NotificationReceived {
        from_device_id: String,
        notif_key: String,
        package_name: String,
        app_name: String,
        title: String,
        body: String,
        has_content_intent: bool,
        can_inline_reply: bool,
    },
    NotificationDismissed {
        from_device_id: String,
        notif_key: String,
    },
    NotificationOpenRemoteRequested {
        from_device_id: String,
        notif_key: String,
        package_name: String,
        prefer_virtual_display: bool,
        virtual_width: u32,
        virtual_height: u32,
        virtual_dpi: u32,
    },
    MediaStateUpdated {
        from_device_id: String,
        player_name: String,
        title: String,
        artist: String,
        album: String,
        playback_state: String,
        position_ms: u64,
        duration_ms: u64,
        volume_pct: u32,
        muted: bool,
    },
}

/// Abstract sender implemented by the control-plane transport layer so `PluginBus` stays decoupled
/// from concrete sockets and is trivially testable in unit/integration tests.
#[async_trait]
pub trait ControlPlaneSender: Send + Sync {
    async fn send_plugin_envelope(
        &self,
        peer_id: DeviceId,
        envelope: PluginEnvelope,
    ) -> Result<(), PluginError>;
}

/// Shared execution context passed to every `PeerPlugin` callback.
pub struct PluginContext {
    local_device_id: DeviceId,
    local_device_name: RwLock<String>,
    trust_store: Arc<RwLock<DeviceTrustStore>>,
    connected_peers: Arc<RwLock<HashMap<DeviceId, ConnectedPeerInfo>>>,
    sender: Arc<dyn ControlPlaneSender>,
    bulk_tokens: Arc<BulkTokenRegistry>,
    bulk_transport: Option<Arc<dyn BulkStreamTransport>>,
    ui_events_tx: broadcast::Sender<PluginUiEvent>,
    seq_counter: AtomicU64,
}

impl PluginContext {
    pub fn new(
        local_device_id: DeviceId,
        local_device_name: impl Into<String>,
        trust_store: Arc<RwLock<DeviceTrustStore>>,
        sender: Arc<dyn ControlPlaneSender>,
        bulk_tokens: Arc<BulkTokenRegistry>,
        bulk_transport: Option<Arc<dyn BulkStreamTransport>>,
    ) -> Self {
        let (ui_events_tx, _) = broadcast::channel(256);
        Self {
            local_device_id,
            local_device_name: RwLock::new(local_device_name.into()),
            trust_store,
            connected_peers: Arc::new(RwLock::new(HashMap::new())),
            sender,
            bulk_tokens,
            bulk_transport,
            ui_events_tx,
            seq_counter: AtomicU64::new(1),
        }
    }

    pub fn local_device_id(&self) -> DeviceId {
        self.local_device_id
    }

    pub fn local_device_name(&self) -> String {
        self.local_device_name.read().unwrap().clone()
    }

    pub fn next_seq(&self) -> u64 {
        self.seq_counter.fetch_add(1, Ordering::Relaxed)
    }

    pub fn subscribe_ui_events(&self) -> broadcast::Receiver<PluginUiEvent> {
        self.ui_events_tx.subscribe()
    }

    pub fn emit_ui_event(&self, event: PluginUiEvent) {
        let _ = self.ui_events_tx.send(event);
    }

    pub fn peer_acl(&self, peer_id: &DeviceId) -> Option<PerPeerAcl> {
        let store = self.trust_store.read().unwrap();
        store
            .get(peer_id)
            .filter(|rec| !rec.revoked)
            .map(|rec| rec.acl.clone())
    }

    pub fn connected_peer(&self, peer_id: &DeviceId) -> Option<ConnectedPeerInfo> {
        self.connected_peers.read().unwrap().get(peer_id).cloned()
    }

    pub fn list_connected_peers(&self) -> Vec<ConnectedPeerInfo> {
        self.connected_peers
            .read()
            .unwrap()
            .values()
            .cloned()
            .collect()
    }

    pub fn trust_store(&self) -> &Arc<RwLock<DeviceTrustStore>> {
        &self.trust_store
    }

    pub fn bulk_tokens(&self) -> &Arc<BulkTokenRegistry> {
        &self.bulk_tokens
    }

    pub fn has_bulk_transport(&self) -> bool {
        self.bulk_transport.is_some()
    }

    /// Mint a 32-byte one-time `transfer_token` scoped strictly to `(peer_id, plugin_id, kind, item_id)`.
    pub fn issue_bulk_token(
        &self,
        peer_id: DeviceId,
        plugin_id: &str,
        kind: BulkStreamKindProto,
        item_id: &str,
        max_bytes: u64,
        rate_limit_mbps: u32,
    ) -> Result<[u8; 32], PluginError> {
        self.bulk_tokens
            .issue_token(
                peer_id,
                plugin_id,
                kind,
                item_id,
                max_bytes,
                rate_limit_mbps,
            )
            .ok_or_else(|| {
                PluginError::SecurityRejected(
                    "bulk token rejected (empty item_id or per-peer pending quota exceeded)".into(),
                )
            })
    }

    /// Encode and send a Protobuf plugin payload over `ChannelId::PluginBus` (enforcing frame cap).
    pub async fn send_message<M: Message>(
        &self,
        peer_id: DeviceId,
        plugin_id: &str,
        msg_type: u32,
        reply_to_seq: u64,
        msg: &M,
    ) -> Result<u64, PluginError> {
        let seq = self.next_seq();
        let envelope = PluginEnvelope {
            plugin_id: plugin_id.to_owned(),
            msg_type,
            msg_seq: seq,
            reply_to_seq,
            payload: Bytes::from(msg.encode_to_vec()),
        };
        if envelope.encoded_len() > CONTROL_FRAME_MAX_POST_AUTH {
            return Err(PluginError::InvalidPayload(format!(
                "outbound plugin message for '{plugin_id}' ({} bytes) exceeds {} byte control frame limit",
                envelope.encoded_len(),
                CONTROL_FRAME_MAX_POST_AUTH
            )));
        }
        self.sender.send_plugin_envelope(peer_id, envelope).await?;
        Ok(seq)
    }

    /// Open an on-demand parallel `prismlink-bulk/2` stream to a connected peer.
    pub async fn open_bulk_stream(
        &self,
        peer_id: DeviceId,
        header: BulkStreamHeader,
    ) -> Result<(BoxedBulkStream, BulkStreamAck), PluginError> {
        let transport = self.bulk_transport.as_ref().ok_or_else(|| {
            PluginError::Config("bulk stream transport not configured on this node".into())
        })?;
        let peer = self
            .connected_peer(&peer_id)
            .ok_or_else(|| PluginError::PeerOffline(peer_id.to_string()))?;
        let target = BulkConnectTarget {
            peer_id,
            tcp_addr: peer.tcp_addr,
            via_relay: peer.via_relay,
        };
        Ok(transport.open_bulk_stream(&target, header).await?)
    }
}

/// Core trait implemented by all PrismLink 2.0 cross-device collaboration plugins (P0 & P1).
#[async_trait]
pub trait PeerPlugin: Send + Sync {
    fn id(&self) -> &'static str;

    fn version(&self) -> u32 {
        1
    }

    /// Return true iff `acl` permits this plugin to exchange messages with that peer.
    fn is_allowed(&self, acl: &PerPeerAcl) -> bool;

    async fn on_peer_connected(&self, _ctx: &PluginContext, _peer: &ConnectedPeerInfo) {}

    async fn on_peer_disconnected(&self, _ctx: &PluginContext, _peer_id: DeviceId) {}

    async fn on_message(
        &self,
        ctx: &PluginContext,
        peer_id: DeviceId,
        env: PluginEnvelope,
    ) -> Result<(), PluginError>;

    async fn on_bulk_stream(
        &self,
        _ctx: &PluginContext,
        _peer_id: DeviceId,
        _meta: BulkStreamMeta,
        _stream: BoxedBulkStream,
    ) -> Result<(), PluginError> {
        Err(PluginError::UnsupportedBulkStream(self.id().to_owned()))
    }
}

/// Central plugin registry & ACL-enforcing message router owned by `PeerDaemon`.
pub struct PluginBus {
    ctx: Arc<PluginContext>,
    plugins: RwLock<HashMap<&'static str, Arc<dyn PeerPlugin>>>,
}

impl PluginBus {
    pub fn new(ctx: Arc<PluginContext>) -> Self {
        Self {
            ctx,
            plugins: RwLock::new(HashMap::new()),
        }
    }

    pub fn context(&self) -> &Arc<PluginContext> {
        &self.ctx
    }

    pub fn register<P: PeerPlugin + 'static>(&self, plugin: Arc<P>) {
        let id = plugin.id();
        self.plugins.write().unwrap().insert(id, plugin);
    }

    pub fn supported_plugin_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .plugins
            .read()
            .unwrap()
            .keys()
            .map(|s| (*s).to_owned())
            .collect();
        ids.sort();
        ids
    }

    pub async fn notify_peer_connected(&self, peer: ConnectedPeerInfo) {
        {
            let mut map = self.ctx.connected_peers.write().unwrap();
            if peer.conn_id != 0
                && let Some(cur) = map.get(&peer.device_id)
                && cur.conn_id > peer.conn_id
            {
                return;
            }
            map.insert(peer.device_id, peer.clone());
        }
        self.ctx.emit_ui_event(PluginUiEvent::PeerConnected {
            device_id: peer.device_id.to_string(),
            display_name: peer.display_name.clone(),
            platform_os: peer.platform_os.clone(),
            via_relay: peer.via_relay,
        });

        let acl = self.ctx.peer_acl(&peer.device_id);
        let plugins: Vec<Arc<dyn PeerPlugin>> =
            self.plugins.read().unwrap().values().cloned().collect();
        for plugin in plugins {
            if acl.as_ref().is_some_and(|a| plugin.is_allowed(a)) {
                plugin.on_peer_connected(&self.ctx, &peer).await;
            }
        }
    }

    pub async fn notify_peer_disconnected(&self, peer_id: DeviceId) {
        self.notify_peer_disconnected_conn(peer_id, 0).await;
    }

    /// Remove `peer_id` from `connected_peers` and notify plugins ONLY if `conn_id == 0`
    /// or `conn_id` matches the currently registered connection generation (prevents stale
    /// disconnect cleanup from tearing down a newer live connection).
    pub async fn notify_peer_disconnected_conn(&self, peer_id: DeviceId, conn_id: u64) {
        let removed = {
            let mut map = self.ctx.connected_peers.write().unwrap();
            if conn_id != 0
                && let Some(cur) = map.get(&peer_id)
                && cur.conn_id != conn_id
            {
                return;
            }
            map.remove(&peer_id).is_some()
        };
        if !removed && conn_id != 0 {
            return;
        }
        self.ctx.emit_ui_event(PluginUiEvent::PeerDisconnected {
            device_id: peer_id.to_string(),
        });
        let plugins: Vec<Arc<dyn PeerPlugin>> =
            self.plugins.read().unwrap().values().cloned().collect();
        for plugin in plugins {
            plugin.on_peer_disconnected(&self.ctx, peer_id).await;
        }
    }

    /// Dispatch an inbound `PluginEnvelope` strictly after checking `PerPeerAcl` (fail-closed).
    pub async fn dispatch_message(
        &self,
        peer_id: DeviceId,
        env: PluginEnvelope,
    ) -> Result<(), PluginError> {
        let plugin = {
            let guard = self.plugins.read().unwrap();
            guard.get(env.plugin_id.as_str()).cloned()
        }
        .ok_or_else(|| PluginError::UnknownPlugin(env.plugin_id.clone()))?;

        let acl = self
            .ctx
            .peer_acl(&peer_id)
            .ok_or_else(|| PluginError::AclDenied {
                plugin_id: env.plugin_id.clone(),
            })?;
        if !plugin.is_allowed(&acl) {
            warn!(
                %peer_id,
                plugin = %env.plugin_id,
                "blocked inbound plugin message by PerPeerAcl"
            );
            return Err(PluginError::AclDenied {
                plugin_id: env.plugin_id,
            });
        }
        debug!(%peer_id, plugin = %env.plugin_id, msg_type = env.msg_type, "dispatching plugin msg");
        plugin.on_message(&self.ctx, peer_id, env).await
    }

    /// Dispatch an inbound `prismlink-bulk/2` stream strictly after ACL check (token already verified).
    pub async fn dispatch_bulk_stream(
        &self,
        peer_id: DeviceId,
        meta: BulkStreamMeta,
        stream: BoxedBulkStream,
    ) -> Result<(), PluginError> {
        let plugin = {
            let guard = self.plugins.read().unwrap();
            guard.get(meta.plugin_id.as_str()).cloned()
        }
        .ok_or_else(|| PluginError::UnknownPlugin(meta.plugin_id.clone()))?;

        let acl = self
            .ctx
            .peer_acl(&peer_id)
            .ok_or_else(|| PluginError::AclDenied {
                plugin_id: meta.plugin_id.clone(),
            })?;
        if !plugin.is_allowed(&acl) {
            return Err(PluginError::AclDenied {
                plugin_id: meta.plugin_id,
            });
        }
        plugin
            .on_bulk_stream(&self.ctx, peer_id, meta, stream)
            .await
    }
}
