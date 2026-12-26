//! Unified Android single-`.so` UniFFI bridge for PrismLink 2.0 persistent `PeerDaemon`
//! (invoked by Android's `ForegroundService` for low-power always-on collaboration + on-demand host).

use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

use prismlink_media_common::{ClipboardOsMetadata, LocalClipboardV2Ingest};
use prismlink_peer_daemon::{PeerDaemon, PeerDaemonOptions};
use prismlink_plugin_core::{
    AndroidHostTier, DeviceNetworkType, DeviceTelemetrySnapshot, IncomingRemotePolicy,
    MediaControlAction, MediaPlatformBridge, NotificationPlatformBridge, PerPeerAcl,
    build_notification_sync_msg,
};
use prismlink_protocol::DeviceId;
use prismlink_protocol::proto::{
    MediaPlaybackStateProto, MediaStateMsg, NotificationActionProto, PlatformOs,
};

use crate::PrismLinkFfiError;

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidPerPeerAcl {
    pub allow_telemetry: bool,
    pub allow_clipboard: bool,
    pub clipboard_in_app_only: bool,
    pub clipboard_auto_fetch_lan_mb: u32,
    pub allow_file_share: bool,
    pub allow_notifications: bool,
    pub allow_media_control: bool,
    pub allow_touchpad: bool,
    pub allow_remote_fs: bool,
    pub allow_remote_commands: bool,
    /// `"deny"`, `"ask"`, or `"unattended"`.
    pub incoming_remote_control: String,
    pub rules: HashMap<String, bool>,
    pub migration_review: bool,
}

impl From<&PerPeerAcl> for AndroidPerPeerAcl {
    fn from(a: &PerPeerAcl) -> Self {
        Self {
            allow_telemetry: a.allow_telemetry,
            allow_clipboard: a.allow_clipboard,
            clipboard_in_app_only: a.clipboard_in_app_only,
            clipboard_auto_fetch_lan_mb: a.clipboard_auto_fetch_lan_mb,
            allow_file_share: a.allow_file_share,
            allow_notifications: a.allow_notifications,
            allow_media_control: a.allow_media_control,
            allow_touchpad: a.allow_touchpad,
            allow_remote_fs: a.allow_remote_fs,
            allow_remote_commands: a.allow_remote_commands,
            rules: a.rules.clone().into_iter().collect(),
            migration_review: a.migration_review,
            incoming_remote_control: match a.incoming_remote_control {
                IncomingRemotePolicy::Deny => "deny".into(),
                IncomingRemotePolicy::Ask => "ask".into(),
                IncomingRemotePolicy::Unattended => "unattended".into(),
            },
        }
    }
}

impl From<AndroidPerPeerAcl> for PerPeerAcl {
    fn from(a: AndroidPerPeerAcl) -> Self {
        Self {
            allow_telemetry: a.allow_telemetry,
            allow_clipboard: a.allow_clipboard,
            clipboard_in_app_only: a.clipboard_in_app_only,
            clipboard_auto_fetch_lan_mb: a.clipboard_auto_fetch_lan_mb.min(64),
            allow_file_share: a.allow_file_share,
            allow_notifications: a.allow_notifications,
            allow_media_control: a.allow_media_control,
            allow_touchpad: a.allow_touchpad,
            allow_remote_fs: a.allow_remote_fs,
            allow_remote_commands: a.allow_remote_commands,
            rules: a.rules.into_iter().collect(),
            migration_review: a.migration_review,
            incoming_remote_control: match a.incoming_remote_control.as_str() {
                "deny" => IncomingRemotePolicy::Deny,
                "unattended" => IncomingRemotePolicy::Unattended,
                _ => IncomingRemotePolicy::Ask,
            },
        }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidPairedPeer {
    pub device_id: String,
    pub display_name: String,
    pub custom_alias: Option<String>,
    pub trust_source: String,
    pub last_dial_error: Option<String>,
    pub platform_os: String,
    pub connected: bool,
    pub via_relay: bool,
    pub revoked: bool,
    pub battery_percent: u8,
    pub is_charging: bool,
    pub network_type: String,
    pub remote_host_ready: bool,
    pub remote_endpoints: Vec<String>,
    pub collaboration_endpoints: Vec<String>,
    pub acl: AndroidPerPeerAcl,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidPeerDaemonStatus {
    pub device_id: String,
    pub device_name: String,
    pub listen_port: u16,
    pub connected_peer_count: u32,
    pub active_media_sessions: u32,
    pub collaboration_enabled: bool,
    pub supported_plugins: Vec<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidPeerUiEvent {
    /// JSON-serialized `PluginUiEvent` for flexible Kotlin/Compose dispatching.
    pub event_json: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidClipboardHistoryItem {
    pub item_id: String,
    pub origin_device_id: String,
    pub origin_device_name: String,
    pub created_at_ms: u64,
    pub kind: String,
    pub mime_type: String,
    pub byte_len: u64,
    pub preview_text: String,
    pub inline_text: Option<String>,
    pub thumbnail_bytes: Vec<u8>,
    pub thumbnail_mime: String,
    pub local_blob_ready: bool,
}

/// Unified PrismLink 2.0 Android Peer Daemon handle hosted inside `ForegroundService`.
#[derive(uniffi::Object)]
pub struct PrismLinkPeerDaemon {
    rt: RwLock<Option<tokio::runtime::Runtime>>,
    daemon: Arc<PeerDaemon>,
    ui_queue: Arc<Mutex<VecDeque<String>>>,
}

impl PrismLinkPeerDaemon {
    fn block_on<F: std::future::Future>(&self, fut: F) -> Result<F::Output, PrismLinkFfiError> {
        let guard = self.rt.read().unwrap();
        let rt = guard
            .as_ref()
            .ok_or_else(|| PrismLinkFfiError::ConnectionFailed {
                reason: "peer daemon runtime has shut down".into(),
            })?;
        Ok(rt.block_on(fut))
    }
}

impl Drop for PrismLinkPeerDaemon {
    fn drop(&mut self) {
        self.daemon.shutdown_connections();
        if let Ok(mut guard) = self.rt.write()
            && let Some(rt) = guard.take()
        {
            rt.shutdown_timeout(std::time::Duration::from_millis(500));
        }
    }
}

#[uniffi::export]
impl PrismLinkPeerDaemon {
    #[uniffi::constructor]
    pub fn start(
        storage_dir: String,
        device_name: String,
        tcp_port: u16,
        collaboration_enabled: bool,
        callbacks: Box<dyn AndroidCollaborationCallback>,
    ) -> Result<Arc<Self>, PrismLinkFfiError> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| PrismLinkFfiError::ConnectionFailed {
                reason: format!("failed to build Android peer daemon runtime: {e}"),
            })?;

        let mut opts = PeerDaemonOptions::for_data_dir(PathBuf::from(storage_dir), device_name);
        opts.platform = PlatformOs::Android;
        opts.collaboration_enabled_override = Some(collaboration_enabled);
        let bridge = Arc::new(AndroidBridge(Arc::from(callbacks)));
        opts.media_bridge = Some(bridge.clone());
        opts.clipboard_applier = Some(bridge.clone());
        opts.notification_bridge = Some(bridge);
        opts.bind_addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), tcp_port);

        let daemon = rt.block_on(PeerDaemon::start(opts)).map_err(|e| {
            PrismLinkFfiError::ConnectionFailed {
                reason: e.to_string(),
            }
        })?;

        let ui_queue = Arc::new(Mutex::new(VecDeque::with_capacity(64)));
        let q_clone = Arc::clone(&ui_queue);
        let mut rx = daemon.plugin_bus().context().subscribe_ui_events();
        rt.spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(ev) => {
                        if let Ok(json) = serde_json::to_string(&ev) {
                            let mut q = q_clone.lock().unwrap();
                            if q.len() >= 128 {
                                q.pop_front();
                            }
                            q.push_back(json);
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        Ok(Arc::new(Self {
            rt: RwLock::new(Some(rt)),
            daemon,
            ui_queue,
        }))
    }

    pub fn status(&self) -> AndroidPeerDaemonStatus {
        let snap = self.daemon.status_snapshot();
        AndroidPeerDaemonStatus {
            device_id: snap.device_id,
            device_name: snap.device_name,
            listen_port: self.daemon.listen_addr().port(),
            connected_peer_count: snap.connected_peer_count as u32,
            active_media_sessions: snap.active_media_sessions as u32,
            collaboration_enabled: snap.collaboration_enabled,
            supported_plugins: snap.supported_plugins,
        }
    }

    pub fn issue_pairing_pin(&self) -> String {
        self.daemon.issue_pairing_pin()
    }

    pub fn is_pairing_code_active(&self, code: String) -> bool {
        self.daemon.matches_active_pairing_pin(&code)
    }

    pub fn connect_peer(
        &self,
        tcp_addr: String,
        expected_device_id: Option<String>,
        pairing_pin: Option<String>,
        via_relay: bool,
    ) -> Result<String, PrismLinkFfiError> {
        let addr: SocketAddr = tcp_addr
            .parse()
            .map_err(|e| PrismLinkFfiError::InvalidAddress {
                reason: format!("invalid tcp_addr '{tcp_addr}': {e}"),
            })?;
        let expected = match expected_device_id {
            Some(s) if !s.trim().is_empty() => {
                Some(
                    s.parse::<DeviceId>()
                        .map_err(|e| PrismLinkFfiError::InvalidAddress {
                            reason: e.to_string(),
                        })?,
                )
            }
            _ => None,
        };
        let (peer_id, _outcome) = self
            .block_on(
                self.daemon
                    .connect_to_peer(addr, expected, pairing_pin, via_relay),
            )?
            .map_err(|e| PrismLinkFfiError::ConnectionFailed {
                reason: e.to_string(),
            })?;
        Ok(peer_id.to_string())
    }

    pub fn list_paired_devices(&self) -> Vec<AndroidPairedPeer> {
        self.daemon
            .list_paired_devices_with_status()
            .into_iter()
            .map(|p| {
                let tele = p.telemetry.unwrap_or_default();
                AndroidPairedPeer {
                    device_id: p.record.device_id.to_string(),
                    display_name: p.record.display_name,
                    custom_alias: p.record.custom_alias,
                    trust_source: p.record.trust_source.clone(),
                    last_dial_error: p.last_dial_error,
                    platform_os: p.record.platform_os,
                    connected: p.connected,
                    via_relay: p.via_relay,
                    revoked: p.record.revoked,
                    battery_percent: tele.battery_percent,
                    is_charging: tele.is_charging,
                    network_type: tele.network_type.as_str().to_owned(),
                    remote_host_ready: tele.remote_host_ready,
                    remote_endpoints: endpoints(
                        &p.record.addresses,
                        prismlink_net::DEFAULT_TCP_PORT,
                    ),
                    collaboration_endpoints: endpoints(
                        &p.record.addresses,
                        if p.record.tcp_port == 0
                            || p.record.trust_source == "migrated_v02_known_host"
                        {
                            prismlink_peer_daemon::DEFAULT_PEER_TCP_PORT
                        } else {
                            p.record.tcp_port
                        },
                    ),
                    acl: AndroidPerPeerAcl::from(&p.record.acl),
                }
            })
            .collect()
    }

    pub fn update_peer_acl(
        &self,
        device_id: String,
        acl: AndroidPerPeerAcl,
    ) -> Result<(), PrismLinkFfiError> {
        let id = device_id
            .parse::<DeviceId>()
            .map_err(|e| PrismLinkFfiError::InvalidAddress {
                reason: e.to_string(),
            })?;
        self.daemon
            .update_peer_acl(id, PerPeerAcl::from(acl))
            .map_err(|e| PrismLinkFfiError::ConnectionFailed {
                reason: e.to_string(),
            })?;
        Ok(())
    }

    pub fn revoke_peer(&self, device_id: String) -> Result<(), PrismLinkFfiError> {
        let id = device_id
            .parse::<DeviceId>()
            .map_err(|e| PrismLinkFfiError::InvalidAddress {
                reason: e.to_string(),
            })?;
        self.daemon
            .revoke_peer(id)
            .map_err(|e| PrismLinkFfiError::ConnectionFailed {
                reason: e.to_string(),
            })?;
        Ok(())
    }

    pub fn rename_peer(
        &self,
        device_id: String,
        alias: Option<String>,
    ) -> Result<(), PrismLinkFfiError> {
        let id = device_id
            .parse::<DeviceId>()
            .map_err(|e| PrismLinkFfiError::InvalidAddress {
                reason: e.to_string(),
            })?;
        self.daemon
            .rename_peer(id, alias)
            .map_err(|e| PrismLinkFfiError::ConnectionFailed {
                reason: e.to_string(),
            })?;
        Ok(())
    }

    pub fn set_local_device_name(&self, name: String) -> Result<String, PrismLinkFfiError> {
        self.daemon.set_local_device_name(name).map_err(ffi_failure)
    }

    pub fn reconnect_all(&self) {
        self.daemon.trigger_reconnect_all();
    }

    pub fn set_collaboration_enabled(&self, enabled: bool) -> Result<(), PrismLinkFfiError> {
        self.daemon
            .set_collaboration_enabled(enabled)
            .map_err(ffi_failure)
    }

    pub fn pending_files(&self) -> Vec<AndroidFileOffer> {
        self.daemon
            .pending_files()
            .into_iter()
            .map(|o| AndroidFileOffer {
                device_id: o.device_id,
                transfer_id: o.transfer_id,
                filename: o.filename,
                total_bytes: o.total_bytes,
            })
            .collect()
    }

    pub fn resolve_file(
        &self,
        device_id: String,
        transfer_id: String,
        accept: bool,
    ) -> Result<(), PrismLinkFfiError> {
        self.daemon
            .resolve_file(
                device_id.parse().map_err(ffi_failure)?,
                transfer_id.parse().map_err(ffi_failure)?,
                accept,
            )
            .map_err(ffi_failure)
    }

    pub fn send_file(&self, device_id: String, path: String) -> Result<u64, PrismLinkFfiError> {
        self.block_on(self.daemon.fileshare().send_file_to_peer(
            self.daemon.plugin_bus().context(),
            device_id.parse().map_err(ffi_failure)?,
            std::path::Path::new(&path),
            None,
            0,
            1,
        ))?
        .map_err(ffi_failure)
    }

    pub fn list_notifications(&self) -> Vec<AndroidSyncedNotification> {
        let ctx = self.daemon.plugin_bus().context();
        self.daemon
            .notification()
            .list_notifications()
            .into_iter()
            .filter(|n| {
                n.from_device_id
                    .parse::<DeviceId>()
                    .ok()
                    .and_then(|id| ctx.peer_acl(&id))
                    .is_some_and(|acl| acl.permits("notifications.receive.post"))
            })
            .map(|n| AndroidSyncedNotification {
                device_id: n.from_device_id,
                key: n.notif_key,
                app_name: n.app_name,
                title: n.title,
                body: n.body,
                reply_action: n
                    .actions
                    .into_iter()
                    .find(|a| a.supports_inline_reply)
                    .map(|a| a.action_id),
            })
            .collect()
    }

    pub fn notification_action(
        &self,
        device_id: String,
        key: String,
        reply_action: Option<String>,
        body: String,
    ) -> Result<(), PrismLinkFfiError> {
        let id = device_id.parse().map_err(ffi_failure)?;
        let plugin = self.daemon.notification();
        let ctx = self.daemon.plugin_bus().context();
        if let Some(action) = reply_action {
            self.block_on(plugin.reply_notification(ctx, id, &key, &action, &body))?
                .map_err(ffi_failure)
        } else {
            self.block_on(plugin.dismiss_notification(ctx, id, &key))?
                .map_err(ffi_failure)
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn update_local_telemetry(
        &self,
        battery_percent: u8,
        is_charging: bool,
        network_type: String,
        remote_host_ready: bool,
        android_host_tier: String,
        screen_locked: bool,
    ) -> u32 {
        let net = match network_type.as_str() {
            "ethernet" => DeviceNetworkType::Ethernet,
            "wifi" => DeviceNetworkType::Wifi,
            "cellular" => DeviceNetworkType::Cellular,
            "tailscale" => DeviceNetworkType::Tailscale,
            "relay" => DeviceNetworkType::Relay,
            _ => DeviceNetworkType::Unknown,
        };
        let tier = match android_host_tier.as_str() {
            "shell_adb" => AndroidHostTier::ShellAdb,
            "shizuku" => AndroidHostTier::Shizuku,
            "root" => AndroidHostTier::Root,
            _ => AndroidHostTier::None,
        };
        let snap = DeviceTelemetrySnapshot {
            online: true,
            battery_percent,
            is_charging,
            network_type: net,
            remote_host_ready,
            android_host_tier: tier,
            screen_locked,
            timestamp_ms: 0,
        };
        self.block_on(self.daemon.telemetry().update_local_and_broadcast(
            self.daemon.plugin_bus().context(),
            snap,
            false,
        ))
        .unwrap_or(0) as u32
    }

    pub fn ring_peer(
        &self,
        device_id: String,
        duration_secs: u32,
        stop: bool,
    ) -> Result<(), PrismLinkFfiError> {
        let id = device_id
            .parse::<DeviceId>()
            .map_err(|e| PrismLinkFfiError::InvalidAddress {
                reason: e.to_string(),
            })?;
        self.block_on(self.daemon.telemetry().ring_peer(
            self.daemon.plugin_bus().context(),
            id,
            duration_secs,
            "default",
            stop,
        ))?
        .map_err(|e| PrismLinkFfiError::ConnectionFailed {
            reason: e.to_string(),
        })?;
        Ok(())
    }

    pub fn poll_ui_event(&self) -> Option<AndroidPeerUiEvent> {
        let mut q = self.ui_queue.lock().unwrap();
        q.pop_front()
            .map(|event_json| AndroidPeerUiEvent { event_json })
    }

    pub fn resolve_media_approval(&self, request_id: u64, approved: bool) -> bool {
        self.daemon
            .media_broker()
            .resolve_approval(request_id, approved)
    }

    /// Push a local Android clipboard text copy, strictly honoring Android `EXTRA_IS_SENSITIVE`.
    /// Returns `"rejected_sensitive"`, `"suppressed"`, or `"accepted"`.
    pub fn push_local_clipboard_text(&self, text: String, android_is_sensitive: bool) -> String {
        let meta = ClipboardOsMetadata {
            format_names: vec!["text/plain;charset=utf-8".into()],
            android_is_sensitive,
            windows_can_include_in_history: None,
        };
        match self.block_on(self.daemon.clipboard().broadcast_local_text(
            self.daemon.plugin_bus().context(),
            &text,
            &meta,
        )) {
            Ok(Ok(LocalClipboardV2Ingest::RejectedSensitive)) => "rejected_sensitive".into(),
            Ok(Ok(LocalClipboardV2Ingest::SuppressedAntiLoop)) => "suppressed".into(),
            Ok(Ok(LocalClipboardV2Ingest::Accepted(_))) => "accepted".into(),
            Ok(Err(e)) => format!("error:{e}"),
            Err(e) => format!("error:{e}"),
        }
    }

    pub fn push_local_clipboard_image(
        &self,
        bytes: Vec<u8>,
        android_is_sensitive: bool,
    ) -> Result<bool, PrismLinkFfiError> {
        let meta = ClipboardOsMetadata {
            android_is_sensitive,
            ..Default::default()
        };
        let result = self
            .block_on(self.daemon.clipboard().broadcast_local_image(
                self.daemon.plugin_bus().context(),
                &bytes,
                &meta,
            ))?
            .map_err(ffi_failure)?;
        Ok(matches!(result, LocalClipboardV2Ingest::Accepted(_)))
    }

    pub fn copy_clipboard_blob(
        &self,
        device_id: String,
        item_id: String,
    ) -> Result<(), PrismLinkFfiError> {
        self.block_on(self.daemon.clipboard().fetch_blob_from_peer(
            self.daemon.plugin_bus().context(),
            device_id.parse().map_err(ffi_failure)?,
            &item_id,
            true,
        ))?
        .map(|_| ())
        .map_err(ffi_failure)
    }

    pub fn list_clipboard_history(&self) -> Vec<AndroidClipboardHistoryItem> {
        self.daemon
            .clipboard()
            .history_snapshot()
            .into_iter()
            .map(|i| AndroidClipboardHistoryItem {
                item_id: i.item_id,
                origin_device_id: i.origin_device_id,
                origin_device_name: i.origin_device_name,
                created_at_ms: i.created_at_ms,
                kind: format!("{:?}", i.kind).to_ascii_lowercase(),
                mime_type: i.mime_type,
                byte_len: i.byte_len,
                preview_text: i.preview_text,
                inline_text: i.inline_text,
                thumbnail_bytes: i.thumbnail_bytes,
                thumbnail_mime: i.thumbnail_mime,
                local_blob_ready: i.local_blob_ready,
            })
            .collect()
    }

    pub fn share_url_or_text(
        &self,
        device_id: String,
        is_url: bool,
        content: String,
        title: String,
        auto_open: bool,
    ) -> Result<String, PrismLinkFfiError> {
        let id = device_id
            .parse::<DeviceId>()
            .map_err(|e| PrismLinkFfiError::InvalidAddress {
                reason: e.to_string(),
            })?;
        self.block_on(self.daemon.fileshare().share_url_or_text(
            self.daemon.plugin_bus().context(),
            id,
            is_url,
            &content,
            &title,
            auto_open,
        ))?
        .map_err(|e| PrismLinkFfiError::ConnectionFailed {
            reason: e.to_string(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn broadcast_android_notification(
        &self,
        notif_key: String,
        package_name: String,
        app_name: String,
        title: String,
        body: String,
        post_time_ms: u64,
        icon_png: Vec<u8>,
        reply_action_id: Option<String>,
        has_content_intent: bool,
    ) -> u32 {
        let actions = reply_action_id
            .map(|aid| {
                vec![NotificationActionProto {
                    action_id: aid,
                    title: "Reply".into(),
                    supports_inline_reply: true,
                    reply_hint: "Reply".into(),
                }]
            })
            .unwrap_or_default();
        let msg = build_notification_sync_msg(
            notif_key,
            package_name,
            app_name,
            title,
            body,
            post_time_ms,
            (!icon_png.is_empty()).then_some(icon_png.as_slice()),
            actions,
            has_content_intent,
        );
        self.block_on(
            self.daemon
                .notification()
                .broadcast_notification(self.daemon.plugin_bus().context(), &msg),
        )
        .unwrap_or(0) as u32
    }

    pub fn list_players(&self) -> Vec<AndroidPlayer> {
        self.daemon
            .media()
            .visible_peer_states(self.daemon.plugin_bus().context())
            .into_iter()
            .map(|p| AndroidPlayer {
                device_id: p.device_id,
                player_id: p.player_id,
                player_name: p.player_name,
                title: p.title,
                artist: p.artist,
                album: p.album,
                playing: p.playback_state.eq_ignore_ascii_case("playing"),
                position_ms: p.position_ms,
                duration_ms: p.duration_ms,
                volume_pct: p.volume_pct,
                volume_steps: 0,
                muted: p.muted,
                can_play_pause: p.can_play_pause,
                can_next: p.can_next,
                can_previous: p.can_previous,
                can_seek: p.can_seek,
                can_volume: p.can_volume,
                can_mute: p.can_mute,
                cover: p.cover_thumbnail,
                error_code: p.error_code,
                track_id: p.track_id,
            })
            .collect()
    }

    pub fn send_media_control(
        &self,
        device_id: String,
        player_id: String,
        command: String,
        value: u64,
    ) -> Result<(), PrismLinkFfiError> {
        let id = device_id
            .parse::<DeviceId>()
            .map_err(|e| PrismLinkFfiError::InvalidAddress {
                reason: e.to_string(),
            })?;
        let action = match command.as_str() {
            "play" => MediaControlAction::Play,
            "pause" => MediaControlAction::Pause,
            "next" => MediaControlAction::Next,
            "previous" => MediaControlAction::Previous,
            "seek" => MediaControlAction::Seek(value),
            "set_volume" => MediaControlAction::SetVolume(value.min(100) as u32),
            "mute" => MediaControlAction::Mute,
            "unmute" => MediaControlAction::Unmute,
            _ => {
                return Err(PrismLinkFfiError::InvalidAddress {
                    reason: format!("unknown media command '{command}'"),
                });
            }
        };
        self.block_on(self.daemon.media().send_control_to(
            self.daemon.plugin_bus().context(),
            id,
            &player_id,
            action,
        ))?
        .map_err(|e| PrismLinkFfiError::ConnectionFailed {
            reason: e.to_string(),
        })
    }
}

fn endpoints(addresses: &[String], port: u16) -> Vec<String> {
    addresses
        .iter()
        .filter_map(|addr| {
            let ip = addr
                .parse::<IpAddr>()
                .or_else(|_| addr.parse::<SocketAddr>().map(|a| a.ip()))
                .ok()?;
            Some(SocketAddr::new(ip, port).to_string())
        })
        .collect()
}

fn ffi_failure(e: impl std::fmt::Display) -> PrismLinkFfiError {
    PrismLinkFfiError::ConnectionFailed {
        reason: e.to_string(),
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidFileOffer {
    pub device_id: String,
    pub transfer_id: String,
    pub filename: String,
    pub total_bytes: u64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidSyncedNotification {
    pub device_id: String,
    pub key: String,
    pub app_name: String,
    pub title: String,
    pub body: String,
    pub reply_action: Option<String>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidPlayer {
    pub device_id: String,
    pub player_id: String,
    pub player_name: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playing: bool,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub volume_pct: u32,
    pub volume_steps: u32,
    pub muted: bool,
    pub can_play_pause: bool,
    pub can_next: bool,
    pub can_previous: bool,
    pub can_seek: bool,
    pub can_volume: bool,
    pub can_mute: bool,
    pub cover: Vec<u8>,
    pub error_code: String,
    pub track_id: String,
}

/// Android hooks run on daemon workers. Never call back into the daemon from this interface.
#[uniffi::export(callback_interface)]
pub trait AndroidCollaborationCallback: Send + Sync {
    fn write_clipboard_text(&self, text: String) -> bool;
    fn write_clipboard_png(&self, bytes: Vec<u8>) -> bool;
    fn active_players(&self) -> Option<Vec<AndroidPlayer>>;
    fn control_player(&self, player_id: String, command: String, value: u64) -> String;
    fn dismiss_notification(&self, key: String);
    fn reply_notification(&self, key: String, action_id: String, body: String) -> bool;
    fn open_remote_notification(
        &self,
        notif_key: String,
        package_name: String,
        prefer_virtual_display: bool,
    );
}

struct AndroidBridge(Arc<dyn AndroidCollaborationCallback>);

#[async_trait::async_trait]
impl prismlink_plugin_core::OsClipboardApplier for AndroidBridge {
    async fn apply_text(&self, text: &str) -> Result<(), String> {
        let cb = Arc::clone(&self.0);
        let owned = text.to_owned();
        tokio::task::spawn_blocking(move || cb.write_clipboard_text(owned))
            .await
            .map_err(|_| "clipboard worker failed".to_owned())?
            .then_some(())
            .ok_or_else(|| "clipboard unavailable".into())
    }
    async fn apply_image_png(&self, bytes: &[u8]) -> Result<(), String> {
        let cb = Arc::clone(&self.0);
        let owned = bytes.to_vec();
        tokio::task::spawn_blocking(move || cb.write_clipboard_png(owned))
            .await
            .map_err(|_| "clipboard worker failed".to_owned())?
            .then_some(())
            .ok_or_else(|| "clipboard unavailable".into())
    }
}

#[async_trait::async_trait]
impl NotificationPlatformBridge for AndroidBridge {
    async fn dismiss_local_notification(&self, key: &str) {
        let cb = Arc::clone(&self.0);
        let owned = key.to_owned();
        let _ = tokio::task::spawn_blocking(move || cb.dismiss_notification(owned)).await;
    }
    async fn reply_local_notification(
        &self,
        key: &str,
        action_id: &str,
        body: &str,
    ) -> Result<String, String> {
        let cb = Arc::clone(&self.0);
        let key_owned = key.to_owned();
        let action_owned = action_id.to_owned();
        let body_owned = body.to_owned();
        tokio::task::spawn_blocking(move || {
            cb.reply_notification(key_owned, action_owned, body_owned)
        })
        .await
        .map_err(|_| "execution_failed".to_owned())?
        .then(String::new)
        .ok_or_else(|| "permission_denied".to_owned())
    }
    async fn handle_open_remote_request(
        &self,
        _from_peer: DeviceId,
        notif_key: &str,
        package_name: &str,
        prefer_virtual_display: bool,
        _virtual_width: u32,
        _virtual_height: u32,
        _virtual_dpi: u32,
    ) {
        let cb = Arc::clone(&self.0);
        let key_owned = notif_key.to_owned();
        let pkg_owned = package_name.to_owned();
        let _ = tokio::task::spawn_blocking(move || {
            cb.open_remote_notification(key_owned, pkg_owned, prefer_virtual_display)
        })
        .await;
    }
}

#[async_trait::async_trait]
impl MediaPlatformBridge for AndroidBridge {
    async fn players(&self) -> Result<Vec<MediaStateMsg>, String> {
        let cb = Arc::clone(&self.0);
        let active = tokio::task::spawn_blocking(move || cb.active_players())
            .await
            .map_err(|_| "execution_failed".to_owned())?
            .ok_or_else(|| "permission_denied".to_owned())?;
        Ok(active
            .into_iter()
            .map(|p| MediaStateMsg {
                player_id: p.player_id,
                player_name: p.player_name,
                title: p.title,
                artist: p.artist,
                album: p.album,
                playback_state: if p.playing {
                    MediaPlaybackStateProto::MediaPlaybackPlaying as i32
                } else {
                    MediaPlaybackStateProto::MediaPlaybackPaused as i32
                },
                position_ms: p.position_ms,
                duration_ms: p.duration_ms,
                volume_pct: p.volume_pct.min(100),
                volume_steps: p.volume_steps,
                muted: p.muted,
                can_play_pause: p.can_play_pause,
                can_next: p.can_next,
                can_previous: p.can_previous,
                can_seek: p.can_seek,
                can_volume: p.can_volume,
                can_mute: p.can_mute,
                cover_thumbnail: p.cover.into(),
                track_id: p.track_id,
                cover_mime: "image/jpeg".to_owned(),
                ..Default::default()
            })
            .collect())
    }
    async fn execute_targeted(
        &self,
        player_id: &str,
        action: MediaControlAction,
    ) -> Result<(), String> {
        let (command, value) = match action {
            MediaControlAction::Play => ("play", 0),
            MediaControlAction::Pause => ("pause", 0),
            MediaControlAction::PlayPause => ("play_pause", 0),
            MediaControlAction::Next => ("next", 0),
            MediaControlAction::Previous => ("previous", 0),
            MediaControlAction::Seek(ms) => ("seek", ms),
            MediaControlAction::SetVolume(pct) => ("set_volume", u64::from(pct.min(100))),
            MediaControlAction::Mute => ("mute", 0),
            MediaControlAction::Unmute => ("unmute", 0),
            MediaControlAction::ToggleMute => ("toggle_mute", 0),
        };
        let cb = Arc::clone(&self.0);
        let pid_owned = player_id.to_owned();
        let cmd_owned = command.to_owned();
        let code =
            tokio::task::spawn_blocking(move || cb.control_player(pid_owned, cmd_owned, value))
                .await
                .map_err(|_| "execution_failed".to_owned())?;
        if code.is_empty() { Ok(()) } else { Err(code) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rwlock_runtime_allows_concurrent_block_on_without_deadlock() {
        let rt_lock: Arc<RwLock<Option<tokio::runtime::Runtime>>> = Arc::new(RwLock::new(Some(
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap(),
        )));
        let barrier = Arc::new(tokio::sync::Barrier::new(2));

        let mut handles = Vec::new();
        for _ in 0..2 {
            let lock = Arc::clone(&rt_lock);
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                let guard = lock.read().unwrap();
                let rt = guard.as_ref().unwrap();
                rt.block_on(async move {
                    tokio::time::timeout(std::time::Duration::from_secs(2), b.wait())
                        .await
                        .expect("concurrent FFI block_on calls must not serialize or deadlock");
                });
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let rt = rt_lock.write().unwrap().take();
        if let Some(rt) = rt {
            rt.shutdown_timeout(std::time::Duration::from_secs(1));
        }
    }
}
