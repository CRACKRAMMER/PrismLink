use super::*;
use tokio::net::{TcpListener, TcpStream};

fn wait_for(label: &str, mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(start.elapsed() < Duration::from_secs(4), "{label}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn forward_once(
    client: &PrismLinkAndroidClient,
    host: SocketAddr,
) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let listener = client
        .rt
        .block_on(TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let task = client.rt.spawn(async move {
        let (mut incoming, _) = listener.accept().await.unwrap();
        drop(listener);
        let mut outgoing = TcpStream::connect(host).await.unwrap();
        let _ = tokio::io::copy_bidirectional(&mut incoming, &mut outgoing).await;
    });
    (addr, task)
}

#[test]
fn reconnect_reselects_endpoint_and_keeps_live_permissions() {
    let dir = std::env::temp_dir().join(format!("prismlink-ffi-resume-{}", std::process::id()));
    let client = PrismLinkAndroidClient::new();
    let cfg = HostConfig {
        host_name: "Android-Roaming".into(),
        bind_ip: "127.0.0.1".parse().unwrap(),
        tcp_port: 0,
        udp_port: 0,
        enable_mdns: false,
        enable_webrtc_gateway: false,
        enable_admin_http: false,
        enable_tray: false,
        issue_pin_on_start: false,
        require_pin_always: true,
        test_pattern: true,
        settings_path: Some(dir.join("host.toml")),
        admin_session_path: Some(dir.join("admin.json")),
        data_dir: dir.clone(),
        ..HostConfig::default()
    };
    let running = client.rt.block_on(async {
        HostServer::new(
            cfg,
            proto::PlatformOs::Linux,
            Arc::new(TestPatternPipelineFactory::new(640, 360, 30)),
            Arc::new(NoopInput),
        )
        .unwrap()
        .start()
        .await
        .unwrap()
    });
    let admin = running.admin_handle();
    let (primary, link) = forward_once(&client, running.tcp_addr);
    let mut cfg = AndroidConnectConfig {
        candidate_tcp_addrs: vec![primary.to_string()],
        udp_port: running.udp_addr.port(),
        pin: Some(running.issue_pin().pin),
        expected_host_id: Some(running.host_id.to_string()),
        unattended_password: None,
        relay_server: None,
        relay_key: None,
        codec: "h264".into(),
        width: 640,
        height: 360,
        fps: 30,
        bitrate_kbps: 15_000,
        chroma_444: false,
        hdr10: false,
        mute_host_speakers: false,
        request_auto_unlock: false,
        audio_layout: "2.0".into(),
    };
    client.connect_with_config(cfg.clone()).unwrap();
    wait_for("first frame", || client.poll_video_frame(50).is_some());
    assert!(client.reconnect_with_config(cfg.clone()).is_err());
    assert!(!client.is_disconnected());
    let entry = admin.active_sessions().pop().unwrap();
    let mut permissions = entry.permissions;
    assert!(permissions.allow_keyboard_mouse);
    permissions.allow_keyboard_mouse = false;
    assert!(admin.update_session_permissions(&entry.session_id, permissions));
    wait_for("updated host policy", || {
        !client.session_permissions().allow_keyboard_mouse
    });
    link.abort();
    wait_for("unexpected TCP drop", || {
        client.is_disconnected() && admin.active_sessions().is_empty()
    });
    cfg.pin = None;
    // A transient dial failure must not throw away the interrupted session.
    assert!(client.reconnect_with_config(cfg.clone()).is_err());
    let (secondary, _next) = forward_once(&client, running.tcp_addr);
    cfg.candidate_tcp_addrs.push(secondary.to_string());
    assert_eq!(client.reconnect_with_config(cfg.clone()).unwrap(), "h264");
    wait_for("fresh video on the replacement route", || {
        client.poll_video_frame(50).is_some()
    });
    assert_eq!(
        client
            .session
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .host_tcp_addr,
        secondary
    );
    wait_for(
        "resume must retain the Host's live input restriction",
        || !client.session_permissions().allow_keyboard_mouse,
    );
    assert!(admin.disconnect_all_sessions() > 0);
    wait_for("host ended session", || client.is_disconnected());
    assert!(
        client
            .disconnect_reason()
            .is_some_and(|reason| !reason.allow_reconnect)
    );
    assert!(client.reconnect_with_config(cfg.clone()).is_err());
    client.disconnect();
    assert!(client.reconnect_with_config(cfg).is_err());
    client.rt.block_on(running.shutdown());
    drop(client);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn disconnect_interrupts_an_inflight_connection() {
    let client = PrismLinkAndroidClient::new();
    let listener = client
        .rt
        .block_on(TcpListener::bind("127.0.0.1:0"))
        .unwrap();
    let addr = listener.local_addr().unwrap();
    let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let port = udp.local_addr().unwrap().port();
    let dialer = client.clone();
    let thread = std::thread::spawn(move || {
        dialer.connect_lan(
            addr.to_string(),
            port,
            None,
            None,
            None,
            "h264".to_owned(),
            640,
            360,
            30,
        )
    });
    let (_pending, _) = client.rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(3), listener.accept())
            .await
            .unwrap()
            .unwrap()
    });
    client.disconnect();
    wait_for("disconnect must cancel the pending handshake", || {
        thread.is_finished()
    });
    assert!(
        matches!(thread.join().unwrap(), Err(PrismLinkFfiError::ConnectionFailed { reason })
        if reason.contains("cancelled") || reason.contains("superseded"))
    );
    assert!(client.pending_approval().is_none());
    assert!(client.is_disconnected());
}

// A running Android Host and its independent collaboration service share the
// same local policy file, but have their own invitation codes and sockets.
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn access_e2e_revocation_expires_invitations_across_services() {
    use prismlink_peer_daemon::{PeerDaemon, PeerDaemonOptions};
    let root = std::env::temp_dir().join(format!(
        "pl-access-{}",
        IdentityKeypair::generate().node_id()
    ));
    let dir = root.join("android");
    let start = |path, name| {
        let mut opts = PeerDaemonOptions::for_data_dir(path, name);
        opts.bind_addr = "127.0.0.1:0".parse().unwrap();
        opts.collaboration_enabled_override = Some(true);
        PeerDaemon::start(opts)
    };
    let android = start(dir.clone(), "Phone").await.unwrap();
    let computer = start(root.join("desktop"), "Desktop").await.unwrap();
    use prismlink_host_core::pairing::{AuthorizedClient, TrustSource, TrustStore};
    computer
        .connect_to_peer(
            android.listen_addr(),
            Some(android.device_id()),
            Some(android.issue_pairing_pin()),
            false,
        )
        .await
        .unwrap();
    let mut legacy = TrustStore::new();
    legacy.insert(AuthorizedClient {
        client_id: computer.device_id(),
        client_name: "Desktop".into(),
        ed25519_pubkey_hex: android
            .trust_store()
            .read()
            .unwrap()
            .get(&computer.device_id())
            .unwrap()
            .ed25519_pubkey_hex
            .clone(),
        trust_source: TrustSource::PairingPin,
        allow_auto_unlock: true,
        skip_approval: true,
    });
    legacy
        .save_to_path(&dir.join("authorized_clients.toml"))
        .unwrap();
    let host = HostServer::new_managed(
        HostConfig {
            bind_ip: "127.0.0.1".parse().unwrap(),
            tcp_port: 0,
            udp_port: 0,
            enable_mdns: false,
            enable_webrtc_gateway: false,
            enable_admin_http: false,
            enable_tray: false,
            issue_pin_on_start: false,
            require_pin_always: true,
            test_pattern: true,
            data_dir: dir.clone(),
            settings_path: Some(dir.join("host.toml")),
            ..Default::default()
        },
        proto::PlatformOs::Android,
        Arc::new(TestPatternPipelineFactory::new(640, 360, 30)),
        Arc::new(NoopInput),
    )
    .unwrap()
    .start()
    .await
    .unwrap();
    let admin = host.admin_handle();
    let pair = |code| {
        computer.connect_to_peer(
            android.listen_addr(),
            Some(android.device_id()),
            Some(code),
            false,
        )
    };
    tokio::time::timeout(Duration::from_secs(12), async {
        assert!(admin.list_devices()[0].allow_auto_unlock);
        assert!(admin.issue_pin().await.active);
        android.revoke_peer(computer.device_id()).unwrap();
        assert!(!admin.pin_status().await.active);
        // Simulate a failed legacy purge followed by a read before re-pair.
        legacy
            .save_to_path(&dir.join("authorized_clients.toml"))
            .unwrap();
        assert!(admin.list_devices().is_empty());
        let fresh = admin.issue_pin().await.pin.unwrap();
        assert_eq!(admin.pin_status().await.pin.as_ref(), Some(&fresh));
        pair(android.issue_pairing_pin()).await.unwrap();
        assert!(
            admin.list_devices().is_empty(),
            "old grants survived re-pair"
        );
        assert!(
            TrustStore::load_from_path(&dir.join("authorized_clients.toml"))
                .unwrap()
                .list()
                .is_empty()
        );
        let code = android.issue_pairing_pin();
        assert!(android.matches_active_pairing_pin(&code));
        assert!(
            admin
                .revoke_device(&computer.device_id().to_string())
                .unwrap()
        );
        assert!(!android.matches_active_pairing_pin(&code));
        assert!(android.status_snapshot().pairing_generation.is_none());
        assert!(pair(code).await.is_err());
        let fresh = android.issue_pairing_pin();
        assert!(android.matches_active_pairing_pin(&fresh));
        pair(fresh).await.unwrap();
        assert!(android.status_snapshot().pairing_generation.is_none());
    })
    .await
    .unwrap();
    host.shutdown().await;
    drop(android);
    drop(computer);
    let _ = std::fs::remove_dir_all(root);
}
