//! A client may reconnect before the Host observes the old TCP connection closing.
use super::*;
use tokio::time::timeout;

#[test]
fn resume_before_old_tcp_closes_retains_live_permissions() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "prismlink-overlap-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(overlap(&tmp_dir));
    drop(runtime); // Join the Host's blocking audit writes before cleanup.
    std::fs::remove_dir_all(tmp_dir).unwrap();
}

async fn overlap(tmp_dir: &std::path::Path) {
    let cfg = HostConfig {
        host_name: "Resume-Host".into(),
        bind_ip: "127.0.0.1".parse().unwrap(),
        tcp_port: 0,
        udp_port: 0,
        require_pin_always: false,
        data_dir: tmp_dir.to_owned(),
        settings_path: Some(tmp_dir.join("host.toml")),
        admin_session_path: Some(tmp_dir.join("admin_session.json")),
        enable_mdns: false,
        enable_webrtc_gateway: false,
        enable_admin_http: false,
        enable_tray: false,
        test_pattern: true,
        issue_pin_on_start: false,
        ..HostConfig::default()
    };
    let recorder = Arc::new(RecordingInputInjector::default());
    let host = HostServer::new(
        cfg,
        PlatformOs::Linux,
        Arc::new(TestPatternPipelineFactory::new(1280, 720, 60)),
        recorder.clone(),
    )
    .unwrap();
    let running = host.start().await.unwrap();
    let pin = running.issue_pin().pin;

    let client_id = IdentityKeypair::generate();
    let mut opts = ConnectOptions::direct_lan(
        running.tcp_addr,
        running.udp_addr.port(),
        ScenePreset::FpsEsports,
    );
    opts.pairing_pin = Some(pin);
    let session = match connect_to_host(&client_id, opts).await.unwrap() {
        ConnectOutcome::Connected(s) => s,
        ConnectOutcome::PinRequired { .. } => panic!("PIN should succeed"),
    };

    let admin = running.admin_handle();
    let before = session.session_id;
    session
        .video_rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap();
    let mut permissions = admin.active_sessions().pop().unwrap().permissions;
    session.send_discrete(DiscreteEventKind::Key {
        hid_usage: 4,
        pressed: true,
    });
    session.send_discrete(DiscreteEventKind::MouseButton {
        button: 1,
        pressed: true,
    });
    timeout(Duration::from_secs(1), async {
        while recorder.keys.lock().unwrap().is_empty()
            || recorder.buttons.lock().unwrap().is_empty()
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    permissions.allow_keyboard_mouse = false;
    permissions.allow_file_transfer = false;
    assert!(admin.update_session_permissions(&before.to_string(), permissions));
    assert_eq!(*recorder.keys.lock().unwrap(), [(4, true), (4, false)]);
    assert_eq!(
        *recorder.buttons.lock().unwrap(),
        [(MouseButton::Left, true), (MouseButton::Left, false)]
    );
    let resume = || {
        let mut options = ConnectOptions::direct_lan(
            running.tcp_addr,
            running.udp_addr.port(),
            ScenePreset::FpsEsports,
        );
        options.expected_host_id = Some(running.host_id);
        (options.resume_session_id, options.resume_token) = session.resume_credentials();
        options
    };
    let mut mismatched = resume();
    mismatched.resume_token[0] ^= 1;
    assert!(connect_to_host(&client_id, mismatched).await.is_err());
    let different_client = IdentityKeypair::generate();
    assert!(connect_to_host(&different_client, resume()).await.is_err());
    assert_eq!(admin.active_sessions().len(), 1);
    assert!(!session.is_disconnected());

    let replacement = match connect_to_host(&client_id, resume()).await.unwrap() {
        ConnectOutcome::Connected(s) => s,
        ConnectOutcome::PinRequired { .. } => panic!("already approved"),
    };
    replacement
        .video_rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap();
    let entries = admin.active_sessions();
    assert_eq!(
        entries.len(),
        1,
        "overlap must not create a second live session"
    );
    assert_eq!(entries[0].session_id, replacement.session_id.to_string());
    assert!(!entries[0].permissions.allow_keyboard_mouse);
    assert!(!entries[0].permissions.allow_file_transfer);
    timeout(Duration::from_secs(2), async {
        while !session.is_disconnected()
            || replacement
                .session_permissions
                .read()
                .unwrap()
                .allow_keyboard_mouse
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    replacement.send_relative_mouse(11, 12);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(recorder.relative_moves.lock().unwrap().is_empty());
    // Even after the old task is gone a duplicate reconnect must not
    // become an ordinary paired login with the default permissions.
    assert!(matches!(
        connect_to_host(&client_id, resume()).await.unwrap(),
        ConnectOutcome::PinRequired { .. }
    ));
    assert_eq!(admin.active_sessions().len(), 1);
    assert!(!admin.active_sessions()[0].permissions.allow_keyboard_mouse);
    replacement.disconnect();
    running.shutdown().await;
}
