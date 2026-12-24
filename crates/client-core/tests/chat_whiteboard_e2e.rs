use std::sync::Arc;
use std::time::Duration;

use prismlink_client_core::{
    ClientAnnotationAction, ClientAnnotationEvent, ConnectOptions, ConnectOutcome, connect_to_host,
};
use prismlink_host_core::{
    HostConfig, HostError, HostServer, InputInjector, TestPatternPipelineFactory,
};
use prismlink_media_common::{MouseButton, ScenePreset};
use prismlink_protocol::{IdentityKeypair, proto::PlatformOs};

struct NoopInput;
impl InputInjector for NoopInput {
    fn move_mouse_relative(&self, _dx: f32, _dy: f32) -> Result<(), HostError> {
        Ok(())
    }
    fn move_mouse_absolute(&self, _nx: f32, _ny: f32, _display_id: u32) -> Result<(), HostError> {
        Ok(())
    }
    fn mouse_button(&self, _button: MouseButton, _pressed: bool) -> Result<(), HostError> {
        Ok(())
    }
    fn mouse_scroll(&self, _dx: f32, _dy: f32) -> Result<(), HostError> {
        Ok(())
    }
    fn key_event(&self, _hid_usage: u16, _pressed: bool) -> Result<(), HostError> {
        Ok(())
    }
    fn inject_utf8_text(&self, _text: &str) -> Result<(), HostError> {
        Ok(())
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_chat_and_whiteboard_roundtrip_between_client_and_host_admin() {
    let data_dir = std::env::temp_dir().join(format!(
        "prismlink-chat-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::create_dir_all(&data_dir);

    let client_id_kp = IdentityKeypair::generate();
    let cfg = HostConfig {
        host_name: "ChatTestHost".into(),
        bind_ip: "127.0.0.1".parse().unwrap(),
        tcp_port: 0,
        udp_port: 0,
        enable_mdns: false,
        enable_webrtc_gateway: false,
        enable_admin_http: false,
        issue_pin_on_start: true,
        require_pin_always: true,
        test_pattern: true,
        data_dir: data_dir.clone(),
        ..HostConfig::default()
    };

    let running = HostServer::new(
        cfg,
        PlatformOs::Linux,
        Arc::new(TestPatternPipelineFactory::new(640, 360, 30)),
        Arc::new(NoopInput),
    )
    .expect("construct host server")
    .start()
    .await
    .expect("start host server");
    let admin = running.admin_handle();
    let pin = admin.issue_pin().await.pin.expect("pin issued");

    let mut opts = ConnectOptions::direct_lan(
        running.tcp_addr,
        running.udp_addr.port(),
        ScenePreset::FpsEsports,
    );
    opts.pairing_pin = Some(pin);
    opts.target_width = 640;
    opts.target_height = 360;
    opts.target_fps = 30;

    let sess = match connect_to_host(&client_id_kp, opts)
        .await
        .expect("connect to host")
    {
        ConnectOutcome::Connected(s) => s,
        ConnectOutcome::PinRequired { .. } => panic!("unexpected PinRequired"),
    };

    // 1. Client -> Host chat appears in Host Admin session chat log
    let sent = sess.send_chat_message("hello host from client");
    assert_eq!(sent.text, "hello host from client");

    let sid = sess.session_id.to_string();
    let mut seen_on_host = false;
    for _ in 0..40 {
        if let Some(msgs) = admin.list_session_chat(&sid)
            && msgs
                .iter()
                .any(|m| m.text == "hello host from client" && !m.from_host)
        {
            seen_on_host = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        seen_on_host,
        "client chat message should arrive in host admin chat history"
    );

    // 2. Host Admin -> Client reply arrives on sess.chat_rx
    let reply = admin
        .send_session_chat(&sid, "roger that from host")
        .expect("host sends chat reply");
    assert!(reply.from_host);

    let received = sess
        .chat_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("client should receive host chat reply");
    assert_eq!(received.text, "roger that from host");
    assert!(received.from_host);

    // 3. Whiteboard stroke + laser pointer send cleanly over ControlSignaling without dropping session
    sess.send_annotation(ClientAnnotationEvent {
        stroke_id: 1,
        action: ClientAnnotationAction::Stroke,
        display_id: 0,
        color_argb: 0xFFEF4444,
        stroke_width: 3.0,
        points: vec![(0.1, 0.2), (0.5, 0.6)],
        from_host: false,
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(!sess.is_disconnected());

    sess.disconnect();
    running.shutdown().await;
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn managed_native_session_respects_device_approval_revocation_and_reconnect() {
    let data_dir = std::env::temp_dir().join(format!(
        "prismlink-chat-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::create_dir_all(&data_dir);

    let client_id_kp = IdentityKeypair::generate();
    let cfg = HostConfig {
        host_name: "ChatTestHost".into(),
        bind_ip: "127.0.0.1".parse().unwrap(),
        tcp_port: 0,
        udp_port: 0,
        enable_mdns: false,
        enable_webrtc_gateway: false,
        enable_admin_http: false,
        issue_pin_on_start: true,
        require_pin_always: false,
        test_pattern: true,
        data_dir: data_dir.clone(),
        ..HostConfig::default()
    };

    let running = HostServer::new_managed(
        cfg,
        PlatformOs::Linux,
        Arc::new(TestPatternPipelineFactory::new(640, 360, 30)),
        Arc::new(NoopInput),
    )
    .expect("construct host server")
    .start()
    .await
    .expect("start host server");
    let admin = running.admin_handle();
    let pin = admin.issue_pin().await.pin.expect("pin issued");

    let mut opts = ConnectOptions::direct_lan(
        running.tcp_addr,
        running.udp_addr.port(),
        ScenePreset::FpsEsports,
    );
    opts.pairing_pin = Some(pin);
    opts.target_width = 640;
    opts.target_height = 360;
    opts.target_fps = 30;

    let path = data_dir.join("paired_devices.toml");
    let client_store = data_dir.join("controller/paired_devices.toml");
    opts.device_policy_path = Some(client_store.clone());
    let connect = connect_to_host(&client_id_kp, opts);
    let approve = async {
        loop {
            if let Some(req) = admin.list_pending_approvals().first() {
                assert!(admin.decide_pending_approval(
                    &req.request_id,
                    prismlink_host_core::ApprovalDecision::Accept(Default::default())
                ));
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(connect, approve)
    })
    .await
    .unwrap();
    let ConnectOutcome::Connected(sess) = result.unwrap() else {
        panic!("pairing failed")
    };
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(active) = admin.active_sessions().first() {
                assert!(!active.permissions.can_clipboard());
                assert!(!active.permissions.can_file_transfer());
                assert!(active.permissions.allow_keyboard_mouse);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let controller =
        prismlink_plugin_core::DeviceTrustStore::load_from_path(&client_store).unwrap();
    let paired = controller.get(&sess.host_id).unwrap();
    assert!(!paired.revoked && !paired.acl.allow_clipboard && !paired.acl.allow_notifications);
    let policy = std::fs::read_to_string(&path).unwrap();
    let restrict = |old: &str, new: &str| {
        let changed = policy.replace(old, new);
        assert_ne!(policy, changed);
        let tmp = path.with_extension("new");
        std::fs::write(&tmp, changed).unwrap();
        std::fs::rename(tmp, &path).unwrap();
    };
    restrict(
        "[devices.acl.rules]",
        "[devices.acl.rules]\n\"remote.input\" = false",
    );
    tokio::time::timeout(Duration::from_secs(3), async {
        while !admin
            .active_sessions()
            .iter()
            .any(|s| s.permissions.view_only)
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(!sess.is_disconnected());
    restrict("= \"ask\"", "= \"deny\"");
    tokio::time::timeout(Duration::from_secs(4), async {
        while !sess.is_disconnected() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let reconnect = ConnectOptions::direct_lan(
        running.tcp_addr,
        running.udp_addr.port(),
        ScenePreset::FpsEsports,
    );
    let denial = tokio::time::timeout(
        Duration::from_secs(3),
        connect_to_host(&client_id_kp, reconnect),
    )
    .await
    .unwrap();
    assert!(denial.is_err());
    assert!(admin.list_pending_approvals().is_empty());
    running.shutdown().await;
    let _ = std::fs::remove_dir_all(data_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn collaboration_pairing_is_recognized_without_another_pin_and_deny_retires_pending_prompt() {
    use prismlink_plugin_core::{DeviceTrustStore, IncomingRemotePolicy, hex_encode_32};
    let client = IdentityKeypair::generate();
    let dir = std::env::temp_dir().join(format!("pl-paired-{}", client.node_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("paired_devices.toml");
    let mut store = DeviceTrustStore::from_toml_str(&format!(
        r#"
schema_version=3
[[devices]]
device_id="{}"
ed25519_pubkey_hex="{}"
display_name="Already paired"
trust_source="pairing_pin"
"#,
        client.node_id(),
        hex_encode_32(&client.public_key_bytes())
    ))
    .unwrap();
    store.save_to_path(&path).unwrap();
    let cfg = HostConfig {
        bind_ip: "127.0.0.1".parse().unwrap(),
        tcp_port: 0,
        udp_port: 0,
        enable_mdns: false,
        enable_webrtc_gateway: false,
        enable_admin_http: false,
        issue_pin_on_start: false,
        require_pin_always: true,
        test_pattern: true,
        data_dir: dir.clone(),
        ..Default::default()
    };
    let host = HostServer::new_managed(
        cfg,
        PlatformOs::Linux,
        Arc::new(TestPatternPipelineFactory::new(640, 360, 30)),
        Arc::new(NoopInput),
    )
    .unwrap()
    .start()
    .await
    .unwrap();
    let admin = host.admin_handle();
    let connect =
        || ConnectOptions::direct_lan(host.tcp_addr, host.udp_addr.port(), ScenePreset::FpsEsports);
    let revoke = async {
        loop {
            if let Some(req) = admin.list_pending_approvals().first() {
                store
                    .get_mut(&client.node_id())
                    .unwrap()
                    .acl
                    .incoming_remote_control = IncomingRemotePolicy::Deny;
                store.save_to_path(&path).unwrap();
                return req.request_id.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let (result, id) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(connect_to_host(&client, connect()), revoke)
    })
    .await
    .unwrap();
    assert!(result.is_err());
    assert!(!admin.decide_pending_approval(
        &id,
        prismlink_host_core::ApprovalDecision::Accept(Default::default())
    ));
    assert!(admin.active_sessions().is_empty());
    store
        .get_mut(&client.node_id())
        .unwrap()
        .acl
        .incoming_remote_control = IncomingRemotePolicy::Unattended;
    store.save_to_path(&path).unwrap();
    let connected =
        tokio::time::timeout(Duration::from_secs(5), connect_to_host(&client, connect()))
            .await
            .unwrap()
            .unwrap();
    let ConnectOutcome::Connected(session) = connected else {
        panic!("collaboration pairing should not request another PIN")
    };
    session.disconnect();
    host.shutdown().await;
    let _ = std::fs::remove_dir_all(dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn access_e2e_revocation_requires_new_pin_and_approval_and_resets_grants() {
    use prismlink_host_core::ApprovalDecision;
    use prismlink_plugin_core::{DeviceTrustStore, IncomingRemotePolicy};
    let client = IdentityKeypair::generate();
    let id = client.node_id();
    let dir = std::env::temp_dir().join(format!("pl-repair-{id}"));
    std::fs::create_dir_all(&dir).unwrap();
    let host = HostServer::new_managed(
        HostConfig {
            host_name: "Access QA".into(),
            bind_ip: "127.0.0.1".parse().unwrap(),
            tcp_port: 0,
            udp_port: 0,
            enable_mdns: false,
            enable_webrtc_gateway: false,
            enable_admin_http: false,
            issue_pin_on_start: false,
            require_pin_always: true,
            test_pattern: true,
            data_dir: dir.clone(),
            ..Default::default()
        },
        PlatformOs::Android,
        Arc::new(TestPatternPipelineFactory::new(640, 360, 30)),
        Arc::new(NoopInput),
    )
    .unwrap()
    .start()
    .await
    .unwrap();
    let admin = host.admin_handle();
    let path = dir.join("paired_devices.toml");
    let controller = dir.join("controller/paired_devices.toml");
    let dial = |pin: Option<String>| {
        let mut opts = ConnectOptions::direct_lan(
            host.tcp_addr,
            host.udp_addr.port(),
            ScenePreset::FpsEsports,
        );
        opts.device_policy_path = Some(controller.clone());
        opts.pairing_pin = pin;
        connect_to_host(&client, opts)
    };
    let decide = |allow: bool, repair: bool| {
        let admin = admin.clone();
        async move {
            loop {
                if let Some(request) = admin.list_pending_approvals().first() {
                    assert_eq!(request.via == "RePair", repair);
                    // Stay pending across a policy-watcher tick, including during re-pair.
                    tokio::time::sleep(Duration::from_millis(230)).await;
                    assert!(admin.decide_pending_approval(
                        &request.request_id,
                        if allow {
                            ApprovalDecision::Accept(Default::default())
                        } else {
                            ApprovalDecision::Reject("operator declined".into())
                        }
                    ));
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(18), async {
        for _ in 0..2 {
            assert!(matches!(
                dial(None).await.unwrap(),
                ConnectOutcome::PinRequired { .. }
            ));
        }
        assert_eq!(admin.pairing_attempts().len(), 1);
        assert!(admin.list_pending_approvals().is_empty());
        assert!(admin.pin_status().await.pin.is_none());
        let code = admin.issue_pin().await.pin.unwrap();
        let (first, ()) = tokio::join!(dial(Some(code.clone())), decide(true, false));
        let ConnectOutcome::Connected(session) = first.unwrap() else {
            panic!("first pairing")
        };
        let remote = session.host_id;
        let mut store = DeviceTrustStore::load_from_path(&path).unwrap();
        store.get_mut(&id).unwrap().acl.allow_notifications = true;
        store.save_to_path(&path).unwrap();
        let stale = admin.issue_pin().await.pin.unwrap();
        assert!(admin.revoke_device(&id.to_string()).unwrap());
        while !session.is_disconnected() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(matches!(
            dial(None).await.unwrap(),
            ConnectOutcome::PinRequired { .. }
        ));
        assert!(!matches!(
            dial(Some(stale)).await,
            Ok(ConnectOutcome::Connected(_))
        ));
        let pin = admin.issue_pin().await.pin.unwrap();
        let (denied, ()) = tokio::join!(dial(Some(pin)), decide(false, true));
        assert!(denied.is_err());
        assert!(
            DeviceTrustStore::load_from_path(&path)
                .unwrap()
                .get(&id)
                .unwrap()
                .revoked
        );
        let pin = admin.issue_pin().await.pin.unwrap();
        let (approved, ()) = tokio::join!(dial(Some(pin)), decide(true, true));
        let ConnectOutcome::Connected(repaired) = approved.unwrap() else {
            panic!("repair")
        };
        let device = admin
            .list_devices()
            .into_iter()
            .find(|d| d.client_id == id)
            .unwrap();
        assert!(!device.allow_auto_unlock && !device.skip_approval);
        let fresh = DeviceTrustStore::load_from_path(&path).unwrap();
        let record = fresh.get(&id).unwrap();
        assert!(!record.revoked && !record.acl.allow_notifications);
        assert_eq!(
            record.acl.incoming_remote_control,
            IncomingRemotePolicy::Ask
        );
        repaired.disconnect();
        let (again, ()) = tokio::join!(dial(None), decide(true, false));
        let ConnectOutcome::Connected(reconnected) = again.unwrap() else {
            panic!("repeated PIN")
        };
        reconnected.disconnect();
        let mut local = DeviceTrustStore::load_from_path(&controller).unwrap();
        local.revoke(&remote).unwrap();
        local.save_to_path(&controller).unwrap();
        assert!(matches!(
            dial(None).await.unwrap(),
            ConnectOutcome::PinRequired { .. }
        ));
        assert!(!matches!(
            dial(Some(code)).await,
            Ok(ConnectOutcome::Connected(_))
        ));
        let pin = admin.issue_pin().await.pin.unwrap();
        let (reapproved, ()) = tokio::join!(dial(Some(pin)), decide(true, false));
        let ConnectOutcome::Connected(last) = reapproved.unwrap() else {
            panic!("local repair")
        };
        assert!(
            !DeviceTrustStore::load_from_path(&controller)
                .unwrap()
                .get(&remote)
                .unwrap()
                .revoked
        );
        last.disconnect();
        while !admin.active_sessions().is_empty() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    host.shutdown().await;
    drop(admin);
    for retry in 0..5 {
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => break,
            Err(e) if retry < 4 && e.kind() == std::io::ErrorKind::DirectoryNotEmpty => {
                tokio::time::sleep(Duration::from_millis(50)).await
            }
            Err(e) => panic!("{e}"),
        }
    }
}
