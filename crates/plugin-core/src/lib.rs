pub mod acl;
pub mod bus;
pub mod clipboard;
pub mod error;
pub mod extensions;
pub mod fileshare;
pub mod media;
pub mod notification;
pub mod telemetry;

pub use acl::{
    DeviceTrustStore, IncomingRemotePolicy, MigrationReport, PairedDeviceRecord, PerPeerAcl,
    atomic_write_secret_file, hex_encode_32, migrate_v02_config_dir, now_unix_ms, now_unix_secs,
};
pub use bus::{
    BulkStreamMeta, ConnectedPeerInfo, ControlPlaneSender, PeerPlugin, PluginBus, PluginContext,
    PluginUiEvent,
};
pub use clipboard::{
    ClipboardPlugin, MSG_CLIPBOARD_BLOB_GRANT, MSG_CLIPBOARD_BLOB_REQUEST, MSG_CLIPBOARD_V2_SYNC,
    NoopClipboardApplier, OsClipboardApplier, PLUGIN_ID_CLIPBOARD,
};
pub use error::PluginError;
pub use extensions::{
    CommandWhitelist, MSG_COMMANDS_INVOKE, MSG_COMMANDS_LIST_REQ, MSG_COMMANDS_LIST_RESP,
    MSG_COMMANDS_RESULT, MSG_REMOTEFS_REQUEST, MSG_REMOTEFS_RESPONSE, MSG_TOUCHPAD_EVENT,
    NoopTouchpadBridge, PLUGIN_ID_COMMANDS, PLUGIN_ID_REMOTEFS, PLUGIN_ID_TOUCHPAD,
    RemoteCommandsPlugin, RemoteFsPlugin, TouchpadPlatformBridge, TouchpadPlugin,
    WhitelistedCommandDef, is_valid_command_id,
};
pub use fileshare::{
    FileSharePlugin, MSG_FILE_SHARE_ACCEPT, MSG_FILE_SHARE_OFFER, MSG_FILE_SHARE_PROGRESS,
    MSG_SHARE_URL_OR_TEXT, MSG_SHARE_URL_OR_TEXT_ACK, NoopUrlShareHandler, PLUGIN_ID_FILESHARE,
    UrlShareHandler, validate_share_url,
};
pub use media::{
    MSG_MEDIA_CONTROL, MSG_MEDIA_STATE, MediaControlAction, MediaControlPlugin,
    MediaPlatformBridge, NoopMediaBridge, PLUGIN_ID_MEDIA, PeerMediaState,
};
pub use notification::{
    MSG_NOTIFICATION_DISMISS, MSG_NOTIFICATION_OPEN_REMOTE, MSG_NOTIFICATION_REPLY,
    MSG_NOTIFICATION_REPLY_ACK, MSG_NOTIFICATION_SYNC, NoopNotificationBridge,
    NotificationPlatformBridge, NotificationPlugin, PLUGIN_ID_NOTIFICATION, SyncedNotification,
    SyncedNotificationAction, build_notification_sync_msg,
};
pub use telemetry::{
    AndroidHostTier, DeviceNetworkType, DeviceTelemetrySnapshot, MSG_RING_DEVICE_ACK,
    MSG_RING_DEVICE_REQUEST, MSG_TELEMETRY_STATUS, NoopRingHandler, PLUGIN_ID_TELEMETRY,
    RingDeviceHandler, TELEMETRY_PUSH_INTERVAL, TelemetryPlugin,
};

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex, RwLock};

    use async_trait::async_trait;
    use prismlink_net::BulkTokenRegistry;
    use prismlink_protocol::{DeviceId, IdentityKeypair, proto::PluginEnvelope};

    use super::*;

    struct RecordingSender {
        sent: Mutex<Vec<(DeviceId, PluginEnvelope)>>,
    }

    impl RecordingSender {
        fn new() -> Self {
            Self {
                sent: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl ControlPlaneSender for RecordingSender {
        async fn send_plugin_envelope(
            &self,
            peer_id: DeviceId,
            envelope: PluginEnvelope,
        ) -> Result<(), PluginError> {
            self.sent.lock().unwrap().push((peer_id, envelope));
            Ok(())
        }
    }

    #[test]
    fn migrate_v02_config_dir_preserves_device_id_and_imports_clients_and_hosts() {
        let tmp = std::env::temp_dir().join(format!(
            "prismlink-v2-migrate-test-{}-{}",
            std::process::id(),
            rand::random::<u32>()
        ));
        std::fs::create_dir_all(&tmp).unwrap();

        let host_kp = IdentityKeypair::generate();
        let expected_id = host_kp.node_id();
        std::fs::write(tmp.join("host_identity.key"), host_kp.seed_bytes()).unwrap();

        let peer_a = IdentityKeypair::generate();
        let peer_b = IdentityKeypair::generate();
        let auth_toml = format!(
            r#"
[[clients]]
client_id = "{}"
client_name = "My Laptop"
ed25519_pubkey_hex = "{}"
skip_approval = true
"#,
            peer_a.node_id(),
            hex_encode_32(&peer_a.public_key_bytes()),
        );
        std::fs::write(tmp.join("authorized_clients.toml"), auth_toml).unwrap();

        let known_toml = format!(
            r#"
[[hosts]]
host_id = "{}"
display_name = "Workstation"
platform_os = "linux"
addresses = ["192.168.1.20"]
tcp_port = 48989
"#,
            peer_b.node_id(),
        );
        std::fs::write(tmp.join("known_hosts.toml"), known_toml).unwrap();

        let (migrated_kp, store, report) = migrate_v02_config_dir(&tmp).unwrap();
        assert_eq!(migrated_kp.node_id(), expected_id);
        assert!(report.identity_migrated_from_host_key);
        assert_eq!(report.imported_authorized_clients, 1);
        assert_eq!(report.imported_known_hosts, 1);

        let rec_a = store.get(&peer_a.node_id()).unwrap();
        assert_eq!(rec_a.acl.incoming_remote_control, IncomingRemotePolicy::Ask);
        assert!(!rec_a.acl.allow_clipboard);
        assert!(rec_a.acl.migration_review);
        assert!(store.is_trusted(&peer_a.node_id(), &peer_a.public_key_bytes()));

        let rec_b = store.get(&peer_b.node_id()).unwrap();
        assert_eq!(rec_b.acl.incoming_remote_control, IncomingRemotePolicy::Ask);
        assert_eq!(rec_b.addresses, vec!["192.168.1.20"]);
        assert!(store.is_trusted(&peer_b.node_id(), &peer_b.public_key_bytes()));

        // Re-running migration is strictly idempotent
        let (kp2, _store2, report2) = migrate_v02_config_dir(&tmp).unwrap();
        assert_eq!(kp2.node_id(), expected_id);
        assert!(!report2.identity_migrated_from_host_key);
        assert_eq!(report2.imported_authorized_clients, 0);
        assert_eq!(report2.imported_known_hosts, 0);

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn plugin_bus_enforces_per_peer_acl_and_routes_telemetry_and_ring() {
        let local_kp = IdentityKeypair::generate();
        let peer_kp = IdentityKeypair::generate();
        let peer_id = peer_kp.node_id();

        let mut store = DeviceTrustStore::new();
        store.upsert(PairedDeviceRecord {
            device_id: peer_id,
            ed25519_pubkey_hex: hex_encode_32(&peer_kp.public_key_bytes()),
            display_name: "Pixel 9".into(),
            custom_alias: None,
            platform_os: "android".into(),
            paired_at_unix: now_unix_secs(),
            last_seen_unix: now_unix_secs(),
            revoked: false,
            trust_source: "pairing_pin".into(),
            addresses: vec!["127.0.0.1".into()],
            tcp_port: 48990,
            acl: PerPeerAcl::default(),
        });
        let store = Arc::new(RwLock::new(store));
        let sender = Arc::new(RecordingSender::new());
        let ctx = Arc::new(PluginContext::new(
            local_kp.node_id(),
            "Linux Desktop",
            store.clone(),
            sender.clone(),
            Arc::new(BulkTokenRegistry::new()),
            None,
        ));
        let bus = PluginBus::new(ctx.clone());
        let telemetry = Arc::new(TelemetryPlugin::new(
            DeviceTelemetrySnapshot::default(),
            Arc::new(NoopRingHandler),
        ));
        bus.register(telemetry.clone());

        let mut ui_rx = ctx.subscribe_ui_events();

        // Dispatch valid telemetry status
        let status = DeviceTelemetrySnapshot {
            online: true,
            battery_percent: 82,
            is_charging: true,
            network_type: DeviceNetworkType::Wifi,
            remote_host_ready: true,
            android_host_tier: AndroidHostTier::ShellAdb,
            screen_locked: false,
            timestamp_ms: 12345,
        };
        let env = PluginEnvelope {
            plugin_id: PLUGIN_ID_TELEMETRY.into(),
            msg_type: MSG_TELEMETRY_STATUS,
            msg_seq: 1,
            reply_to_seq: 0,
            payload: bytes::Bytes::from(prost::Message::encode_to_vec(&status.to_proto())),
        };
        bus.dispatch_message(peer_id, env).await.unwrap();
        let saved = telemetry.peer_snapshot(&peer_id).unwrap();
        assert_eq!(saved.battery_percent, 82);
        assert_eq!(saved.android_host_tier, AndroidHostTier::ShellAdb);
        assert!(matches!(
            ui_rx.try_recv().unwrap(),
            PluginUiEvent::TelemetryUpdated {
                battery_percent: 82,
                ..
            }
        ));

        // Dispatch ring device -> responds with RingDeviceAck
        let ring_req = prismlink_protocol::proto::RingDeviceRequestMsg {
            duration_secs: 10,
            pattern: "urgent".into(),
            stop: false,
        };
        let ring_env = PluginEnvelope {
            plugin_id: PLUGIN_ID_TELEMETRY.into(),
            msg_type: MSG_RING_DEVICE_REQUEST,
            msg_seq: 2,
            reply_to_seq: 0,
            payload: bytes::Bytes::from(prost::Message::encode_to_vec(&ring_req)),
        };
        bus.dispatch_message(peer_id, ring_env).await.unwrap();
        assert_eq!(sender.sent.lock().unwrap().len(), 1);
        assert_eq!(
            sender.sent.lock().unwrap()[0].1.msg_type,
            MSG_RING_DEVICE_ACK
        );

        // Disable allow_telemetry in PerPeerAcl -> fail-closed rejection!
        let denied_acl = PerPeerAcl {
            allow_telemetry: false,
            ..Default::default()
        };
        store.write().unwrap().update_acl(&peer_id, denied_acl);
        let blocked_env = PluginEnvelope {
            plugin_id: PLUGIN_ID_TELEMETRY.into(),
            msg_type: MSG_TELEMETRY_STATUS,
            msg_seq: 3,
            reply_to_seq: 0,
            payload: bytes::Bytes::from(prost::Message::encode_to_vec(&status.to_proto())),
        };
        assert!(matches!(
            bus.dispatch_message(peer_id, blocked_env).await,
            Err(PluginError::AclDenied { .. })
        ));
    }

    #[test]
    fn url_share_scheme_allowlist_blocks_dangerous_uris() {
        assert_eq!(
            validate_share_url("https://github.com/CRACKRAMMER/PrismLink").unwrap(),
            "https://github.com/CRACKRAMMER/PrismLink"
        );
        assert_eq!(
            validate_share_url("http://192.168.1.10:8080/docs").unwrap(),
            "http://192.168.1.10:8080/docs"
        );
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ms-msdt:/id PCWDiagnostic",
            "data:text/html,<script>alert(1)</script>",
            "vbscript:msgbox(1)",
            "https://user:pass@evil.com/phish",
            "https://example.com/\r\ninjected",
            "   ",
        ] {
            assert!(
                validate_share_url(bad).is_err(),
                "dangerous URL '{bad}' MUST be rejected"
            );
        }
    }

    #[tokio::test]
    async fn notification_and_media_plugins_sync_reply_dismiss_and_control() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct MockNotifBridge {
            shown: AtomicUsize,
            replied: AtomicUsize,
            opened_remote: AtomicUsize,
        }
        #[async_trait]
        impl NotificationPlatformBridge for MockNotifBridge {
            async fn show_native_notification(
                &self,
                _notif: &SyncedNotification,
                _icon: Option<&[u8]>,
            ) {
                self.shown.fetch_add(1, Ordering::AcqRel);
            }
            async fn reply_local_notification(
                &self,
                _k: &str,
                _a: &str,
                _t: &str,
            ) -> Result<String, String> {
                self.replied.fetch_add(1, Ordering::AcqRel);
                Ok("replied".into())
            }
            async fn handle_open_remote_request(
                &self,
                _p: DeviceId,
                _k: &str,
                _pkg: &str,
                _v: bool,
                _w: u32,
                _h: u32,
                _d: u32,
            ) {
                self.opened_remote.fetch_add(1, Ordering::AcqRel);
            }
        }

        struct MockMediaBridge {
            last_action: Mutex<Option<MediaControlAction>>,
        }
        #[async_trait]
        impl MediaPlatformBridge for MockMediaBridge {
            async fn players(
                &self,
            ) -> Result<Vec<prismlink_protocol::proto::MediaStateMsg>, String> {
                let volume_pct = match *self.last_action.lock().unwrap() {
                    Some(MediaControlAction::SetVolume(v)) => v,
                    _ => 0,
                };
                Ok(vec![prismlink_protocol::proto::MediaStateMsg {
                    player_id: "mock".into(),
                    can_volume: true,
                    volume_pct,
                    ..Default::default()
                }])
            }
            async fn execute_targeted(
                &self,
                player_id: &str,
                action: MediaControlAction,
            ) -> Result<(), String> {
                assert_eq!(player_id, "mock");
                *self.last_action.lock().unwrap() = Some(action);
                Ok(())
            }
        }

        let local_kp = IdentityKeypair::generate();
        let peer_kp = IdentityKeypair::generate();
        let peer_id = peer_kp.node_id();
        let mut store = DeviceTrustStore::new();
        store.upsert(PairedDeviceRecord {
            device_id: peer_id,
            ed25519_pubkey_hex: hex_encode_32(&peer_kp.public_key_bytes()),
            display_name: "Phone".into(),
            custom_alias: None,
            platform_os: "android".into(),
            paired_at_unix: 1,
            last_seen_unix: 1,
            revoked: false,
            trust_source: "test".into(),
            addresses: vec![],
            tcp_port: 48990,
            acl: PerPeerAcl {
                allow_notifications: true,
                ..Default::default()
            },
        });
        let ctx = Arc::new(PluginContext::new(
            local_kp.node_id(),
            "Desktop",
            Arc::new(RwLock::new(store)),
            Arc::new(RecordingSender::new()),
            Arc::new(BulkTokenRegistry::new()),
            None,
        ));
        let bus = PluginBus::new(ctx.clone());
        let notif_bridge = Arc::new(MockNotifBridge {
            shown: AtomicUsize::new(0),
            replied: AtomicUsize::new(0),
            opened_remote: AtomicUsize::new(0),
        });
        let notif_plugin = Arc::new(NotificationPlugin::new(notif_bridge.clone()));
        let media_bridge = Arc::new(MockMediaBridge {
            last_action: Mutex::new(None),
        });
        let media_plugin = Arc::new(MediaControlPlugin::new(media_bridge.clone()));
        bus.register(notif_plugin.clone());
        bus.register(media_plugin.clone());

        let sync_msg = build_notification_sync_msg(
            "0|com.chat|9".into(),
            "com.chat".into(),
            "ChatApp".into(),
            "Alice".into(),
            "See you soon!".into(),
            999_000,
            Some(b"PNG-ICON-BYTES"),
            vec![prismlink_protocol::proto::NotificationActionProto {
                action_id: "reply-0".into(),
                title: "Reply".into(),
                supports_inline_reply: true,
                reply_hint: "Message".into(),
            }],
            true,
        );
        bus.dispatch_message(
            peer_id,
            PluginEnvelope {
                plugin_id: PLUGIN_ID_NOTIFICATION.into(),
                msg_type: MSG_NOTIFICATION_SYNC,
                msg_seq: 1,
                reply_to_seq: 0,
                payload: bytes::Bytes::from(prost::Message::encode_to_vec(&sync_msg)),
            },
        )
        .await
        .unwrap();
        assert_eq!(notif_bridge.shown.load(Ordering::Acquire), 1);
        assert_eq!(notif_plugin.list_notifications().len(), 1);

        bus.notify_peer_connected(ConnectedPeerInfo {
            device_id: peer_id,
            display_name: "phone".into(),
            platform_os: "android".into(),
            tcp_addr: "127.0.0.1:48990".parse().unwrap(),
            via_relay: false,
            supported_plugins: vec![PLUGIN_ID_NOTIFICATION.into()],
            conn_id: 1,
        })
        .await;
        assert_eq!(
            notif_plugin.broadcast_notification(&ctx, &sync_msg).await,
            1
        );
        let reply_msg = prismlink_protocol::proto::NotificationReplyMsg {
            notif_key: "0|com.chat|9".into(),
            action_id: "reply-0".into(),
            reply_text: "On my way!".into(),
        };
        bus.dispatch_message(
            peer_id,
            PluginEnvelope {
                plugin_id: PLUGIN_ID_NOTIFICATION.into(),
                msg_type: MSG_NOTIFICATION_REPLY,
                msg_seq: 2,
                reply_to_seq: 0,
                payload: bytes::Bytes::from(prost::Message::encode_to_vec(&reply_msg)),
            },
        )
        .await
        .unwrap();
        assert_eq!(notif_bridge.replied.load(Ordering::Acquire), 1);

        ctx.trust_store()
            .write()
            .unwrap()
            .get_mut(&peer_id)
            .unwrap()
            .acl
            .incoming_remote_control = IncomingRemotePolicy::Unattended;
        let open_msg = prismlink_protocol::proto::NotificationOpenRemoteMsg {
            notif_key: "0|com.chat|9".into(),
            package_name: "com.chat".into(),
            prefer_virtual_display: true,
            virtual_width: 1080,
            virtual_height: 2400,
            virtual_dpi: 420,
        };
        bus.dispatch_message(
            peer_id,
            PluginEnvelope {
                plugin_id: PLUGIN_ID_NOTIFICATION.into(),
                msg_type: MSG_NOTIFICATION_OPEN_REMOTE,
                msg_seq: 3,
                reply_to_seq: 0,
                payload: bytes::Bytes::from(prost::Message::encode_to_vec(&open_msg)),
            },
        )
        .await
        .unwrap();
        assert_eq!(notif_bridge.opened_remote.load(Ordering::Acquire), 1);

        let media_ctrl = prismlink_protocol::proto::MediaControlMsg {
            action: prismlink_protocol::proto::MediaControlActionProto::MediaControlActionSetVolume
                as i32,
            seek_position_ms: 0,
            volume_pct: 65,
            request_id: 1,
            player_id: "mock".into(),
            ..Default::default()
        };
        bus.dispatch_message(
            peer_id,
            PluginEnvelope {
                plugin_id: PLUGIN_ID_MEDIA.into(),
                msg_type: MSG_MEDIA_CONTROL,
                msg_seq: 4,
                reply_to_seq: 0,
                payload: bytes::Bytes::from(prost::Message::encode_to_vec(&media_ctrl)),
            },
        )
        .await
        .unwrap();
        assert_eq!(
            *media_bridge.last_action.lock().unwrap(),
            Some(MediaControlAction::SetVolume(65))
        );

        // P0-10 Audit regression: `incoming_remote_control = Deny` MUST block `MSG_NOTIFICATION_OPEN_REMOTE`
        // even when `allow_notifications` remains `true`!
        ctx.trust_store().write().unwrap().update_acl(
            &peer_id,
            PerPeerAcl {
                allow_notifications: true,
                incoming_remote_control: IncomingRemotePolicy::Deny,
                ..Default::default()
            },
        );
        let denied_open = bus
            .dispatch_message(
                peer_id,
                PluginEnvelope {
                    plugin_id: PLUGIN_ID_NOTIFICATION.into(),
                    msg_type: MSG_NOTIFICATION_OPEN_REMOTE,
                    msg_seq: 5,
                    reply_to_seq: 0,
                    payload: bytes::Bytes::from(prost::Message::encode_to_vec(&open_msg)),
                },
            )
            .await;
        assert!(matches!(denied_open, Err(PluginError::AclDenied { .. })));
        assert_eq!(notif_bridge.opened_remote.load(Ordering::Acquire), 1);
    }

    #[tokio::test]
    async fn p1_extensions_enforce_default_deny_acl_path_confinement_etag_and_command_whitelist() {
        use prost::Message;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingTouchpad {
            hits: AtomicUsize,
        }
        #[async_trait]
        impl TouchpadPlatformBridge for CountingTouchpad {
            async fn handle_touchpad_event(
                &self,
                _from_peer: DeviceId,
                _ev: &prismlink_protocol::proto::TouchpadEventMsg,
            ) -> Result<(), String> {
                self.hits.fetch_add(1, Ordering::AcqRel);
                Ok(())
            }
        }

        let local_kp = IdentityKeypair::generate();
        let peer_kp = IdentityKeypair::generate();
        let peer_id = peer_kp.node_id();
        let mut store = DeviceTrustStore::new();
        // Default PerPeerAcl has all P1 extensions set to FALSE (fail-closed!)
        store.upsert(PairedDeviceRecord {
            device_id: peer_id,
            ed25519_pubkey_hex: hex_encode_32(&peer_kp.public_key_bytes()),
            display_name: "Phone".into(),
            custom_alias: None,
            platform_os: "android".into(),
            paired_at_unix: 1,
            last_seen_unix: 1,
            revoked: false,
            trust_source: "test".into(),
            addresses: vec![],
            tcp_port: 48990,
            acl: PerPeerAcl::default(),
        });
        let store = Arc::new(RwLock::new(store));
        let sender = Arc::new(RecordingSender::new());
        let ctx = Arc::new(PluginContext::new(
            local_kp.node_id(),
            "Desktop",
            store.clone(),
            sender.clone(),
            Arc::new(BulkTokenRegistry::new()),
            None,
        ));
        let bus = PluginBus::new(ctx.clone());

        let tp_bridge = Arc::new(CountingTouchpad {
            hits: AtomicUsize::new(0),
        });
        let tp_plugin = Arc::new(TouchpadPlugin::new(tp_bridge.clone()));

        let fs_root = std::env::temp_dir().join(format!(
            "prismlink-p1-remotefs-{}-{}",
            std::process::id(),
            rand::random::<u32>()
        ));
        std::fs::create_dir_all(&fs_root).unwrap();
        std::fs::write(fs_root.join("notes.txt"), b"v1 content").unwrap();
        let rfs_plugin = Arc::new(RemoteFsPlugin::new(fs_root.clone(), false).unwrap());

        let mut wl = CommandWhitelist::new();
        wl.insert(WhitelistedCommandDef {
            command_id: "lock_screen".into(),
            label: "Lock Screen".into(),
            description: "Lock active desktop".into(),
            program: "loginctl".into(),
            args: vec!["lock-session".into()],
        })
        .unwrap();
        let cmd_plugin = Arc::new(RemoteCommandsPlugin::new(wl));

        bus.register(tp_plugin);
        bus.register(rfs_plugin.clone());
        bus.register(cmd_plugin);

        // 1. Default PerPeerAcl MUST block all three P1 plugins fail-closed!
        let tp_env = PluginEnvelope {
            plugin_id: PLUGIN_ID_TOUCHPAD.into(),
            msg_type: MSG_TOUCHPAD_EVENT,
            msg_seq: 1,
            reply_to_seq: 0,
            payload: bytes::Bytes::from(prost::Message::encode_to_vec(
                &prismlink_protocol::proto::TouchpadEventMsg {
                    action:
                        prismlink_protocol::proto::TouchpadActionProto::TouchpadActionRelativeMove
                            as i32,
                    dx: 12.0,
                    dy: -4.0,
                    button_or_hid: 0,
                    pressed: false,
                    utf8_text: String::new(),
                },
            )),
        };
        assert!(matches!(
            bus.dispatch_message(peer_id, tp_env.clone()).await,
            Err(PluginError::AclDenied { .. })
        ));

        // 2. Enable P1 ACL toggles explicitly
        store.write().unwrap().update_acl(
            &peer_id,
            PerPeerAcl {
                allow_touchpad: true,
                allow_remote_fs: true,
                allow_remote_commands: true,
                ..Default::default()
            },
        );
        bus.dispatch_message(peer_id, tp_env).await.unwrap();
        assert_eq!(tp_bridge.hits.load(Ordering::Acquire), 1);

        // 3. RemoteFS blocks path traversal, sensitive files, delete-when-disabled, and stale etag
        let traversal =
            rfs_plugin.handle_request_sync(&prismlink_protocol::proto::RemoteFsRequestMsg {
                request_id: 1,
                op: prismlink_protocol::proto::RemoteFsOpProto::RemoteFsOpStat as i32,
                rel_path: "../../etc/passwd".into(),
                expected_etag: String::new(),
                write_size_bytes: 0,
            });
        assert!(!traversal.ok);

        let stat_ok =
            rfs_plugin.handle_request_sync(&prismlink_protocol::proto::RemoteFsRequestMsg {
                request_id: 2,
                op: prismlink_protocol::proto::RemoteFsOpProto::RemoteFsOpStat as i32,
                rel_path: "notes.txt".into(),
                expected_etag: String::new(),
                write_size_bytes: 0,
            });
        assert!(stat_ok.ok);
        assert!(!stat_ok.etag.is_empty());

        let stale_write =
            rfs_plugin.handle_request_sync(&prismlink_protocol::proto::RemoteFsRequestMsg {
                request_id: 3,
                op: prismlink_protocol::proto::RemoteFsOpProto::RemoteFsOpOpenWrite as i32,
                rel_path: "notes.txt".into(),
                expected_etag: "0000stale".into(),
                write_size_bytes: 12,
            });
        assert!(!stale_write.ok);
        assert!(stale_write.error.contains("optimistic etag conflict"));

        let good_write =
            rfs_plugin.handle_request_sync(&prismlink_protocol::proto::RemoteFsRequestMsg {
                request_id: 4,
                op: prismlink_protocol::proto::RemoteFsOpProto::RemoteFsOpOpenWrite as i32,
                rel_path: "notes.txt".into(),
                expected_etag: stat_ok.etag,
                write_size_bytes: 12,
            });
        assert!(good_write.ok);

        // 4. RemoteCommands accepts whitelisted dry_run & rejects arbitrary shell strings!
        let invoke_ok = PluginEnvelope {
            plugin_id: PLUGIN_ID_COMMANDS.into(),
            msg_type: MSG_COMMANDS_INVOKE,
            msg_seq: 10,
            reply_to_seq: 0,
            payload: bytes::Bytes::from(prost::Message::encode_to_vec(
                &prismlink_protocol::proto::RemoteCommandInvokeMsg {
                    request_id: 10,
                    command_id: "lock_screen".into(),
                    dry_run: true,
                },
            )),
        };
        bus.dispatch_message(peer_id, invoke_ok).await.unwrap();
        let invoke_shell = PluginEnvelope {
            plugin_id: PLUGIN_ID_COMMANDS.into(),
            msg_type: MSG_COMMANDS_INVOKE,
            msg_seq: 11,
            reply_to_seq: 0,
            payload: bytes::Bytes::from(prost::Message::encode_to_vec(
                &prismlink_protocol::proto::RemoteCommandInvokeMsg {
                    request_id: 11,
                    command_id: "sh -c 'rm -rf /'".into(),
                    dry_run: true,
                },
            )),
        };
        bus.dispatch_message(peer_id, invoke_shell).await.unwrap();

        let sent = sender.sent.lock().unwrap();
        let res10 =
            prismlink_protocol::proto::RemoteCommandResultMsg::decode(sent[0].1.payload.clone())
                .unwrap();
        assert!(res10.accepted);
        let res11 =
            prismlink_protocol::proto::RemoteCommandResultMsg::decode(sent[1].1.payload.clone())
                .unwrap();
        assert!(!res11.accepted);

        let _ = std::fs::remove_dir_all(&fs_root);
    }
}
