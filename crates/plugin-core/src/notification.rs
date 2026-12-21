//! P0 Plugin 4 (`core.notification`): Cross-device notification sync (Android -> Desktop native
//! notification centers), deduplicated app icon cache, bidirectional dismiss, inline quick-reply,
//! and M4 Deep-Link ("Click notification on Desktop -> Launch Android Virtual Display at App").

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use bytes::Bytes;
use prismlink_protocol::DeviceId;
use prismlink_protocol::proto::{
    NotificationActionProto, NotificationDismissMsg, NotificationOpenRemoteMsg,
    NotificationReplyAckMsg, NotificationReplyMsg, NotificationSyncMsg, PluginEnvelope,
};
use prost::Message;
use serde::{Deserialize, Serialize};

use crate::{PeerPlugin, PerPeerAcl, PluginContext, PluginError, PluginUiEvent};

pub const PLUGIN_ID_NOTIFICATION: &str = "core.notification";
pub const MSG_NOTIFICATION_SYNC: u32 = 1;
pub const MSG_NOTIFICATION_DISMISS: u32 = 2;
pub const MSG_NOTIFICATION_REPLY: u32 = 3;
pub const MSG_NOTIFICATION_REPLY_ACK: u32 = 4;
pub const MSG_NOTIFICATION_OPEN_REMOTE: u32 = 5;

const MAX_NOTIFICATION_ICON_BYTES: usize = 32 * 1024;
const MAX_NOTIFICATION_ACTIONS: usize = 8;
const MAX_NOTIFICATION_ICON_CACHE_ENTRIES: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedNotificationAction {
    pub action_id: String,
    pub title: String,
    pub supports_inline_reply: bool,
    pub reply_hint: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncedNotification {
    pub from_device_id: String,
    pub notif_key: String,
    pub package_name: String,
    pub app_name: String,
    pub title: String,
    pub body: String,
    pub post_time_ms: u64,
    pub icon_hash_hex: String,
    pub actions: Vec<SyncedNotificationAction>,
    pub has_content_intent: bool,
    pub is_ongoing: bool,
    pub is_clearable: bool,
}

/// Platform bridge implemented on Desktop (DBus / WinRT / UNUserNotificationCenter)
/// and Android (`NotificationListenerService` + `RemoteInput` + `contentIntent` deep-link).
#[async_trait]
#[allow(clippy::too_many_arguments)]
pub trait NotificationPlatformBridge: Send + Sync {
    async fn show_native_notification(
        &self,
        _notif: &SyncedNotification,
        _icon_png: Option<&[u8]>,
    ) {
    }
    async fn dismiss_local_notification(&self, _notif_key: &str) {}
    async fn reply_local_notification(
        &self,
        _notif_key: &str,
        _action_id: &str,
        _reply_text: &str,
    ) -> Result<String, String> {
        Err("inline reply not supported on this platform".into())
    }
    async fn handle_open_remote_request(
        &self,
        _from_peer: DeviceId,
        _notif_key: &str,
        _package_name: &str,
        _prefer_virtual_display: bool,
        _virtual_width: u32,
        _virtual_height: u32,
        _virtual_dpi: u32,
    ) {
    }
}

pub struct NoopNotificationBridge;

#[async_trait]
impl NotificationPlatformBridge for NoopNotificationBridge {}

type PeerIconCache = HashMap<(DeviceId, Vec<u8>), Vec<u8>>;

pub struct NotificationPlugin {
    active_notifications: RwLock<HashMap<(DeviceId, String), SyncedNotification>>,
    icon_cache: RwLock<PeerIconCache>,
    bridge: Arc<dyn NotificationPlatformBridge>,
}

impl NotificationPlugin {
    pub fn new(bridge: Arc<dyn NotificationPlatformBridge>) -> Self {
        Self {
            active_notifications: RwLock::new(HashMap::new()),
            icon_cache: RwLock::new(HashMap::new()),
            bridge,
        }
    }

    pub fn list_notifications(&self) -> Vec<SyncedNotification> {
        let mut list: Vec<SyncedNotification> = self
            .active_notifications
            .read()
            .unwrap()
            .values()
            .cloned()
            .collect();
        list.sort_by(|a, b| b.post_time_ms.cmp(&a.post_time_ms));
        list
    }

    pub fn get_cached_icon(&self, icon_hash: &[u8]) -> Option<Vec<u8>> {
        self.icon_cache
            .read()
            .unwrap()
            .iter()
            .find(|((_, h), _)| h.as_slice() == icon_hash)
            .map(|(_, bytes)| bytes.clone())
    }

    pub fn get_cached_icon_for_peer(&self, peer_id: DeviceId, icon_hash: &[u8]) -> Option<Vec<u8>> {
        self.icon_cache
            .read()
            .unwrap()
            .get(&(peer_id, icon_hash.to_vec()))
            .cloned()
    }

    /// Push a newly posted local notification (typically from Android `NotificationListenerService`)
    /// to all connected peers with `allow_notifications == true`.
    pub async fn broadcast_notification(
        &self,
        ctx: &PluginContext,
        msg: &NotificationSyncMsg,
    ) -> usize {
        if msg.icon_hash.len() == 32
            && !msg.icon_png.is_empty()
            && msg.icon_png.len() <= MAX_NOTIFICATION_ICON_BYTES
            && blake3::hash(&msg.icon_png).as_bytes() == msg.icon_hash.as_ref()
        {
            let mut cache = self.icon_cache.write().unwrap();
            if cache.len() >= MAX_NOTIFICATION_ICON_CACHE_ENTRIES {
                cache.clear();
            }
            cache.insert(
                (ctx.local_device_id(), msg.icon_hash.to_vec()),
                msg.icon_png.to_vec(),
            );
        }
        let mut sent = 0usize;
        for peer in ctx.list_connected_peers() {
            if ctx
                .peer_acl(&peer.device_id)
                .is_some_and(|acl| self.is_allowed(&acl))
                && ctx
                    .send_message(
                        peer.device_id,
                        PLUGIN_ID_NOTIFICATION,
                        MSG_NOTIFICATION_SYNC,
                        0,
                        msg,
                    )
                    .await
                    .is_ok()
            {
                sent += 1;
            }
        }
        sent
    }

    /// Dismiss a synced notification bidirectionally on both local UI and the origin peer.
    pub async fn dismiss_notification(
        &self,
        ctx: &PluginContext,
        peer_id: DeviceId,
        notif_key: &str,
    ) -> Result<(), PluginError> {
        self.active_notifications
            .write()
            .unwrap()
            .remove(&(peer_id, notif_key.to_owned()));
        let msg = NotificationDismissMsg {
            notif_key: notif_key.to_owned(),
        };
        ctx.send_message(
            peer_id,
            PLUGIN_ID_NOTIFICATION,
            MSG_NOTIFICATION_DISMISS,
            0,
            &msg,
        )
        .await?;
        Ok(())
    }

    /// Send an inline quick-reply from Desktop back to Android's `RemoteInput`.
    pub async fn reply_notification(
        &self,
        ctx: &PluginContext,
        peer_id: DeviceId,
        notif_key: &str,
        action_id: &str,
        reply_text: &str,
    ) -> Result<(), PluginError> {
        let msg = NotificationReplyMsg {
            notif_key: notif_key.to_owned(),
            action_id: action_id.to_owned(),
            reply_text: reply_text.to_owned(),
        };
        ctx.send_message(
            peer_id,
            PLUGIN_ID_NOTIFICATION,
            MSG_NOTIFICATION_REPLY,
            0,
            &msg,
        )
        .await?;
        Ok(())
    }

    /// Trigger M4 Deep-Link: click a synced notification on Desktop to open the corresponding
    /// Android App directly inside an independent Virtual Display remote-control window.
    #[allow(clippy::too_many_arguments)]
    pub async fn open_notification_in_remote(
        &self,
        ctx: &PluginContext,
        peer_id: DeviceId,
        notif_key: &str,
        package_name: &str,
        prefer_virtual_display: bool,
        virtual_width: u32,
        virtual_height: u32,
        virtual_dpi: u32,
    ) -> Result<(), PluginError> {
        let msg = NotificationOpenRemoteMsg {
            notif_key: notif_key.to_owned(),
            package_name: package_name.to_owned(),
            prefer_virtual_display,
            virtual_width,
            virtual_height,
            virtual_dpi,
        };
        ctx.send_message(
            peer_id,
            PLUGIN_ID_NOTIFICATION,
            MSG_NOTIFICATION_OPEN_REMOTE,
            0,
            &msg,
        )
        .await?;
        Ok(())
    }
}

#[async_trait]
impl PeerPlugin for NotificationPlugin {
    fn id(&self) -> &'static str {
        PLUGIN_ID_NOTIFICATION
    }

    fn is_allowed(&self, acl: &PerPeerAcl) -> bool {
        acl.allow_notifications
    }

    async fn on_peer_disconnected(&self, _ctx: &PluginContext, peer_id: DeviceId) {
        self.active_notifications
            .write()
            .unwrap()
            .retain(|(pid, _), _| *pid != peer_id);
        self.icon_cache
            .write()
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
            MSG_NOTIFICATION_SYNC => {
                let msg = NotificationSyncMsg::decode(env.payload.as_ref())
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                if msg.icon_png.len() > MAX_NOTIFICATION_ICON_BYTES {
                    return Err(PluginError::InvalidPayload(
                        "notification icon exceeds 32 KiB cap".into(),
                    ));
                }
                let verified_inline_icon = if !msg.icon_png.is_empty() {
                    if msg.icon_hash.len() == 32
                        && blake3::hash(&msg.icon_png).as_bytes() == msg.icon_hash.as_ref()
                    {
                        let mut cache = self.icon_cache.write().unwrap();
                        if cache.len() >= MAX_NOTIFICATION_ICON_CACHE_ENTRIES {
                            cache.clear();
                        }
                        cache.insert((peer_id, msg.icon_hash.to_vec()), msg.icon_png.to_vec());
                        Some(msg.icon_png.to_vec())
                    } else {
                        // Ignore forged/mismatched icon hashes rather than poisoning cache
                        None
                    }
                } else {
                    None
                };
                let icon_png = if verified_inline_icon.is_some() {
                    verified_inline_icon
                } else if msg.icon_hash.len() == 32 {
                    self.get_cached_icon_for_peer(peer_id, &msg.icon_hash)
                } else {
                    None
                };
                let actions: Vec<SyncedNotificationAction> = msg
                    .actions
                    .iter()
                    .take(MAX_NOTIFICATION_ACTIONS)
                    .map(|a: &NotificationActionProto| SyncedNotificationAction {
                        action_id: a.action_id.chars().take(128).collect(),
                        title: a.title.chars().take(128).collect(),
                        supports_inline_reply: a.supports_inline_reply,
                        reply_hint: a.reply_hint.chars().take(128).collect(),
                    })
                    .collect();
                let can_inline_reply = actions.iter().any(|a| a.supports_inline_reply);
                let mut icon_hex = String::with_capacity(msg.icon_hash.len().min(32) * 2);
                for b in msg.icon_hash.iter().take(32) {
                    use std::fmt::Write;
                    let _ = write!(&mut icon_hex, "{b:02x}");
                }
                let notif_key: String = msg.notif_key.chars().take(256).collect();
                let notif = SyncedNotification {
                    from_device_id: peer_id.to_string(),
                    notif_key: notif_key.clone(),
                    package_name: msg.package_name.chars().take(256).collect(),
                    app_name: msg.app_name.chars().take(128).collect(),
                    title: msg.title.chars().take(256).collect(),
                    body: msg.body.chars().take(2048).collect(),
                    post_time_ms: msg.post_time_ms,
                    icon_hash_hex: icon_hex,
                    actions,
                    has_content_intent: msg.has_content_intent,
                    is_ongoing: msg.is_ongoing,
                    is_clearable: msg.is_clearable,
                };
                {
                    let mut active = self.active_notifications.write().unwrap();
                    if active.len() >= 200
                        && let Some(oldest_k) = active
                            .iter()
                            .min_by_key(|(_, n)| n.post_time_ms)
                            .map(|(k, _)| k.clone())
                    {
                        active.remove(&oldest_k);
                    }
                    active.insert((peer_id, notif_key), notif.clone());
                }
                self.bridge
                    .show_native_notification(&notif, icon_png.as_deref())
                    .await;
                ctx.emit_ui_event(PluginUiEvent::NotificationReceived {
                    from_device_id: peer_id.to_string(),
                    notif_key: notif.notif_key,
                    package_name: notif.package_name,
                    app_name: notif.app_name,
                    title: notif.title,
                    body: notif.body,
                    has_content_intent: notif.has_content_intent,
                    can_inline_reply,
                });
                Ok(())
            }
            MSG_NOTIFICATION_DISMISS => {
                let msg = NotificationDismissMsg::decode(env.payload.as_ref())
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                self.active_notifications
                    .write()
                    .unwrap()
                    .remove(&(peer_id, msg.notif_key.clone()));
                self.bridge.dismiss_local_notification(&msg.notif_key).await;
                ctx.emit_ui_event(PluginUiEvent::NotificationDismissed {
                    from_device_id: peer_id.to_string(),
                    notif_key: msg.notif_key,
                });
                Ok(())
            }
            MSG_NOTIFICATION_REPLY => {
                let msg = NotificationReplyMsg::decode(env.payload.as_ref())
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                let ack = match self
                    .bridge
                    .reply_local_notification(&msg.notif_key, &msg.action_id, &msg.reply_text)
                    .await
                {
                    Ok(detail) => NotificationReplyAckMsg {
                        notif_key: msg.notif_key,
                        ok: true,
                        detail,
                    },
                    Err(detail) => NotificationReplyAckMsg {
                        notif_key: msg.notif_key,
                        ok: false,
                        detail,
                    },
                };
                ctx.send_message(
                    peer_id,
                    PLUGIN_ID_NOTIFICATION,
                    MSG_NOTIFICATION_REPLY_ACK,
                    env.msg_seq,
                    &ack,
                )
                .await?;
                Ok(())
            }
            MSG_NOTIFICATION_REPLY_ACK => {
                let _ack = NotificationReplyAckMsg::decode(env.payload.as_ref())
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                Ok(())
            }
            MSG_NOTIFICATION_OPEN_REMOTE => {
                // Fail-closed remote-control ACL gate: `allow_notifications = true` alone MUST
                // NEVER allow bypassing `incoming_remote_control == Deny` to launch apps/remote UI.
                let acl = ctx
                    .peer_acl(&peer_id)
                    .ok_or_else(|| PluginError::AclDenied {
                        plugin_id: "remote_control".into(),
                    })?;
                if acl.incoming_remote_control == crate::IncomingRemotePolicy::Deny {
                    return Err(PluginError::AclDenied {
                        plugin_id: "remote_control".into(),
                    });
                }
                let msg = NotificationOpenRemoteMsg::decode(env.payload.as_ref())
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                self.bridge
                    .handle_open_remote_request(
                        peer_id,
                        &msg.notif_key,
                        &msg.package_name,
                        msg.prefer_virtual_display,
                        msg.virtual_width,
                        msg.virtual_height,
                        msg.virtual_dpi,
                    )
                    .await;
                ctx.emit_ui_event(PluginUiEvent::NotificationOpenRemoteRequested {
                    from_device_id: peer_id.to_string(),
                    notif_key: msg.notif_key,
                    package_name: msg.package_name,
                    prefer_virtual_display: msg.prefer_virtual_display,
                    virtual_width: msg.virtual_width,
                    virtual_height: msg.virtual_height,
                    virtual_dpi: msg.virtual_dpi,
                });
                Ok(())
            }
            other => Err(PluginError::InvalidPayload(format!(
                "unknown core.notification msg_type {other}"
            ))),
        }
    }
}

/// Helper to build a `NotificationSyncMsg` with BLAKE3 icon hashing.
#[allow(clippy::too_many_arguments)]
pub fn build_notification_sync_msg(
    notif_key: String,
    package_name: String,
    app_name: String,
    title: String,
    body: String,
    post_time_ms: u64,
    icon_png: Option<&[u8]>,
    actions: Vec<NotificationActionProto>,
    has_content_intent: bool,
) -> NotificationSyncMsg {
    let (icon_hash, icon_bytes) = match icon_png {
        Some(png) if !png.is_empty() => (
            Bytes::copy_from_slice(blake3::hash(png).as_bytes()),
            Bytes::copy_from_slice(png),
        ),
        _ => (Bytes::new(), Bytes::new()),
    };
    NotificationSyncMsg {
        notif_key,
        package_name,
        app_name,
        title,
        body,
        post_time_ms,
        icon_hash,
        icon_png: icon_bytes,
        actions,
        has_content_intent,
        is_ongoing: false,
        is_clearable: true,
    }
}
