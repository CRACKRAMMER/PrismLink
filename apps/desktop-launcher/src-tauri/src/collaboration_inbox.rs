//! A small memory-only inbox. A peer can offer a URL, but only a specific
//! user action on the local device can open it. Never echo content on a lock screen.
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use async_trait::async_trait;
use prismlink_host_core::tray::TrayLocale;
use prismlink_peer_daemon::{
    DaemonIpcResponse, PeerDaemon, PluginIpcRouter,
    platform_adapters::{DesktopNotificationBridge, open_validated_url_in_browser},
};
use prismlink_plugin_core::{
    NotificationPlatformBridge, PLUGIN_ID_FILESHARE, PluginUiEvent, SyncedNotification,
};
use prismlink_protocol::DeviceId;
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;

#[derive(Clone, Serialize)]
struct Share {
    id: String,
    device_id: DeviceId,
    is_url: bool,
    content: String,
}

impl Share {
    fn authorized(&self, d: &PeerDaemon) -> bool {
        let key = if self.is_url {
            "files.receive.url"
        } else {
            "files.receive.text"
        };
        d.plugin_bus()
            .context()
            .require(self.device_id, key)
            .is_ok()
    }
}

struct Inbox {
    daemon: Weak<PeerDaemon>,
    items: Mutex<VecDeque<Share>>,
}

impl Inbox {
    fn lookup(&self, daemon: &PeerDaemon, action: &str, id: &str) -> Option<Share> {
        let mut items = self.items.lock().unwrap();
        items.retain(|s| s.authorized(daemon));
        let pos = items.iter().position(|s| s.id == id)?;
        if action == "dismiss_received" {
            items.remove(pos)
        } else {
            items.get(pos).cloned()
        }
    }
}

#[async_trait]
impl PluginIpcRouter for Inbox {
    async fn handle_plugin_action(
        &self,
        plugin_id: &str,
        action: &str,
        params: Value,
    ) -> DaemonIpcResponse {
        let deny = || DaemonIpcResponse::Error {
            message: "Share no longer available".into(),
        };
        let Some(d) = self.daemon.upgrade() else {
            return deny();
        };
        if plugin_id != PLUGIN_ID_FILESHARE || !d.status_snapshot().collaboration_enabled {
            return deny();
        }
        if action == "received" {
            let mut items = self.items.lock().unwrap();
            items.retain(|s| s.authorized(&d));
            return DaemonIpcResponse::Ok {
                data: json!(&*items),
            };
        }
        let Some(item) = self.lookup(&d, action, params["id"].as_str().unwrap_or_default()) else {
            return deny();
        };
        if action == "open_received" && item.is_url {
            if !open_validated_url_in_browser(&item.content).await {
                return DaemonIpcResponse::Error {
                    message: "Could not open the URL".into(),
                };
            }
        } else if action != "dismiss_received" {
            return deny();
        }
        DaemonIpcResponse::Ok { data: json!(true) }
    }
}

async fn notify(share: bool) {
    let settings = crate::settings::get_client_settings();
    let locale = TrayLocale::resolve(settings.as_ref().map_or("system", |s| s.ui.locale.as_str()));
    let title = if share {
        locale.text("New share", "收到分享")
    } else {
        locale.text("New device request", "有新的设备请求")
    };
    notify_desktop(
        title,
        locale.text("Open Collaboration to review.", "请打开「跨端协同」查看。"),
    )
    .await;
}

pub(crate) async fn notify_desktop(title: &str, body: &str) {
    let message = SyncedNotification {
        from_device_id: String::new(),
        notif_key: String::new(),
        package_name: "PrismLink".into(),
        app_name: "PrismLink".into(),
        title: title.into(),
        body: body.into(),
        post_time_ms: 0,
        icon_hash_hex: String::new(),
        actions: vec![],
        has_content_intent: false,
        is_ongoing: false,
        is_clearable: true,
    };
    DesktopNotificationBridge
        .show_native_notification(&message, None)
        .await;
}

pub fn start(daemon: &Arc<PeerDaemon>) -> tokio::task::JoinHandle<()> {
    let mut changes = daemon.plugin_bus().context().subscribe_ui_events();
    let inbox = Arc::new(Inbox {
        daemon: Arc::downgrade(daemon),
        items: Mutex::default(),
    });
    daemon.set_plugin_ipc_router(inbox.clone());
    // A network reconnect must not be reported as a new pairing. Only a
    // successful PIN exchange changes pairing time, not last_seen_unix.
    let mut pairings: HashMap<_, _> = daemon
        .trust_store()
        .read()
        .unwrap()
        .list_active()
        .into_iter()
        .filter(|r| r.trust_source == "pairing_pin")
        .map(|r| (r.device_id, r.paired_at_unix))
        .collect();
    tokio::spawn(async move {
        // Do not let stale frontend actions resolve to a new share after daemon restart.
        let mut next = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let mut known = HashSet::new();
        let mut timer = tokio::time::interval(Duration::from_secs(2));
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = timer.tick() => {
                    let Some(daemon) = inbox.daemon.upgrade() else { break };
                    if !daemon.status_snapshot().collaboration_enabled {
                        inbox.items.lock().unwrap().clear();
                        known.clear();
                        continue;
                    }
                    inbox.items.lock().unwrap().retain(|s| s.authorized(&daemon));
                    let ids: HashSet<_> = daemon.pending_files().into_iter().map(|s| s.transfer_id).chain(
                        daemon.media_broker().list_pending_approvals().into_iter().map(|a| format!("remote:{}", a.request_id))
                    ).collect();
                    if !ids.is_subset(&known) { notify(false).await; }
                    known = ids;
                }
                event = changes.recv() => match event {
                    Err(RecvError::Closed) => break,
                    Ok(PluginUiEvent::PeerConnected { device_id, .. }) => {
                        let Ok(id) = device_id.parse::<DeviceId>() else { continue };
                        let Some(d) = inbox.daemon.upgrade() else { break };
                        let stamp = d.trust_store().read().unwrap().get(&id)
                            .filter(|record| !record.revoked && record.trust_source == "pairing_pin")
                            .map(|record| record.paired_at_unix);
                        if let Some(stamp) = stamp && pairings.insert(id, stamp) != Some(stamp) {
                            let settings = crate::settings::get_client_settings();
                            let locale = TrayLocale::resolve(settings.as_ref().map_or("system", |s| s.ui.locale.as_str()));
                            let body = format!("{} · {}", id.short_fingerprint(), locale.text(
                                "Review access in Collaboration → Devices & permissions.",
                                "请在「跨端协同 → 设备与权限」核对授权。",
                            ));
                            notify_desktop(locale.text("Device paired for collaboration", "已配对协同设备"), &body).await;
                        }
                    }
                    Ok(PluginUiEvent::UrlOrTextShared { from_device_id, is_url, content, .. }) => {
                        let Ok(device_id) = from_device_id.parse() else { continue };
                        let Some(d) = inbox.daemon.upgrade() else { break };
                        next = next.wrapping_add(1);
                        let share = Share { id: next.to_string(), device_id, is_url, content };
                        if !d.status_snapshot().collaboration_enabled || !share.authorized(&d) { continue; }
                        {
                            let mut queue = inbox.items.lock().unwrap();
                            queue.push_front(share);
                            queue.truncate(16);
                        }
                        notify(true).await;
                    }
                    _ => {}
                }
            }
        }
    })
}
