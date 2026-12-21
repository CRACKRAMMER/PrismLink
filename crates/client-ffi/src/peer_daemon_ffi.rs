//! Unified Android single-`.so` UniFFI bridge for PrismLink 2.0 persistent `PeerDaemon`
//! (invoked by Android's `ForegroundService` for low-power always-on collaboration + on-demand host).

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use prismlink_media_common::{ClipboardOsMetadata, LocalClipboardV2Ingest};
use prismlink_peer_daemon::{PeerDaemon, PeerDaemonOptions};
use prismlink_plugin_core::{
    AndroidHostTier, DeviceNetworkType, DeviceTelemetrySnapshot, IncomingRemotePolicy,
    MediaControlAction, PerPeerAcl, PluginUiEvent, build_notification_sync_msg,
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
    pub platform_os: String,
    pub connected: bool,
    pub via_relay: bool,
    pub revoked: bool,
    pub battery_percent: u8,
    pub is_charging: bool,
    pub network_type: String,
    pub remote_host_ready: bool,
    pub acl: AndroidPerPeerAcl,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidPeerDaemonStatus {
    pub device_id: String,
    pub device_name: String,
    pub listen_port: u16,
    pub connected_peer_count: u32,
    pub active_media_sessions: u32,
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
    rt: tokio::runtime::Runtime,
    daemon: Arc<PeerDaemon>,
    ui_queue: Arc<Mutex<VecDeque<String>>>,
}

#[uniffi::export]
impl PrismLinkPeerDaemon {
    #[uniffi::constructor]
    pub fn start(
        storage_dir: String,
        device_name: String,
        tcp_port: u16,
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
            rt,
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
            supported_plugins: snap.supported_plugins,
        }
    }

    pub fn issue_pairing_pin(&self) -> String {
        self.daemon.issue_pairing_pin()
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
            .rt
            .block_on(
                self.daemon
                    .connect_to_peer(addr, expected, pairing_pin, via_relay),
            )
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
                    platform_os: p.record.platform_os,
                    connected: p.connected,
                    via_relay: p.via_relay,
                    revoked: p.record.revoked,
                    battery_percent: tele.battery_percent,
                    is_charging: tele.is_charging,
                    network_type: tele.network_type.as_str().to_owned(),
                    remote_host_ready: tele.remote_host_ready,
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
        self.rt
            .block_on(self.daemon.telemetry().update_local_and_broadcast(
                self.daemon.plugin_bus().context(),
                snap,
                false,
            )) as u32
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
        self.rt
            .block_on(self.daemon.telemetry().ring_peer(
                self.daemon.plugin_bus().context(),
                id,
                duration_secs,
                "default",
                stop,
            ))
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
        match self
            .rt
            .block_on(self.daemon.clipboard().broadcast_local_text(
                self.daemon.plugin_bus().context(),
                &text,
                &meta,
            )) {
            Ok(LocalClipboardV2Ingest::RejectedSensitive) => "rejected_sensitive".into(),
            Ok(LocalClipboardV2Ingest::SuppressedAntiLoop) => "suppressed".into(),
            Ok(LocalClipboardV2Ingest::Accepted(_)) => "accepted".into(),
            Err(e) => format!("error:{e}"),
        }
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
        self.rt
            .block_on(self.daemon.fileshare().share_url_or_text(
                self.daemon.plugin_bus().context(),
                id,
                is_url,
                &content,
                &title,
                auto_open,
            ))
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
        self.rt.block_on(
            self.daemon
                .notification()
                .broadcast_notification(self.daemon.plugin_bus().context(), &msg),
        ) as u32
    }

    #[allow(clippy::too_many_arguments)]
    pub fn broadcast_media_state(
        &self,
        player_name: String,
        title: String,
        artist: String,
        album: String,
        playing: bool,
        position_ms: u64,
        duration_ms: u64,
        volume_pct: u32,
        muted: bool,
    ) -> u32 {
        let msg = MediaStateMsg {
            player_name,
            title,
            artist,
            album,
            playback_state: if playing {
                MediaPlaybackStateProto::MediaPlaybackPlaying as i32
            } else {
                MediaPlaybackStateProto::MediaPlaybackPaused as i32
            },
            position_ms,
            duration_ms,
            volume_pct: volume_pct.min(100),
            muted,
            cover_hash: bytes::Bytes::new(),
            cover_thumbnail: bytes::Bytes::new(),
            cover_mime: String::new(),
            can_play_pause: true,
            can_next: true,
            can_previous: true,
            can_seek: duration_ms > 0,
        };
        self.rt.block_on(
            self.daemon
                .media()
                .broadcast_local_state(self.daemon.plugin_bus().context(), &msg),
        ) as u32
    }

    pub fn send_media_control(
        &self,
        device_id: String,
        command: String,
        value: u64,
    ) -> Result<(), PrismLinkFfiError> {
        let id = device_id
            .parse::<DeviceId>()
            .map_err(|e| PrismLinkFfiError::InvalidAddress {
                reason: e.to_string(),
            })?;
        let action = match command.as_str() {
            "play_pause" => MediaControlAction::PlayPause,
            "next" => MediaControlAction::Next,
            "previous" => MediaControlAction::Previous,
            "seek" => MediaControlAction::Seek(value),
            "set_volume" => MediaControlAction::SetVolume(value.min(100) as u32),
            "toggle_mute" => MediaControlAction::ToggleMute,
            _ => {
                return Err(PrismLinkFfiError::InvalidAddress {
                    reason: format!("unknown media command '{command}'"),
                });
            }
        };
        self.rt
            .block_on(self.daemon.media().send_control(
                self.daemon.plugin_bus().context(),
                id,
                action,
            ))
            .map_err(|e| PrismLinkFfiError::ConnectionFailed {
                reason: e.to_string(),
            })
    }
}

#[allow(dead_code)]
fn _keep_types_used(_: PluginUiEvent, _: Duration) {}
