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
