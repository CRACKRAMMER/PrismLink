//! Exercise the production Host and Client over loopback with a controllable NAT.
use super::*;
use std::net::SocketAddr;
use tokio::{net::UdpSocket, time::timeout};

#[test]
fn udp_path_migration_keeps_live_video_input_and_profile_until_validated() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "prismlink-roaming-{}-{}",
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
    runtime.block_on(exercise_paths(&tmp_dir));
    drop(runtime); // Join the Host's blocking audit writes before cleanup.
    std::fs::remove_dir_all(tmp_dir).unwrap();
}

async fn exercise_paths(tmp_dir: &std::path::Path) {
    let cfg = HostConfig {
        host_name: "PathMig-Host".into(),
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

    // Retain coverage for continuous initial delivery before any rebind.
    for _ in 0..5 {
        session
            .video_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
    }
    let mut last = 0;
    let mut check = async |dx: i16| {
        // Drain pre-transition frames so a queued frame cannot mask a stalled path.
        while session.video_rx.try_recv().is_ok() {}
        let frame = session
            .video_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("fresh video should keep flowing");
        assert!(frame.frame_id > last);
        last = frame.frame_id;
        session.send_relative_mouse(dx, -2);
        timeout(Duration::from_secs(1), async {
            while !recorder
                .relative_moves
                .lock()
                .unwrap()
                .contains(&(f32::from(dx), -2.0))
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("relative mouse must reach the host");
    };
    check(1).await;

    // A bound sink acknowledges nothing. Ensure a real probe was sent, and
    // verify continuity both during probing and after the candidate expires.
    let sink = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    session.migrate_udp_path(sink.local_addr().unwrap(), LinkProfile::tailscale_p2p());
    timeout(Duration::from_secs(2), sink.recv_from(&mut [0; 2048]))
        .await
        .expect("candidate must be probed")
        .unwrap();
    for (dx, delay_ms) in [(2, 150), (3, 2200)] {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        check(dx).await;
        assert_eq!(
            session.telemetry.read().unwrap().link_kind,
            LinkProfileKind::LanDirect
        );
        assert_eq!(
            session
                .active_link_profile
                .read()
                .unwrap()
                .max_udp_payload_bytes,
            1420
        );
    }

    // Forward the initial exchange, then lose the reply to the Host's
    // challenge. No packet contents are inspected or modified.
    let host_addr = running.udp_addr;
    let proxy = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    session.migrate_udp_path(proxy.local_addr().unwrap(), LinkProfile::tailscale_p2p());
    let client_addr = timeout(Duration::from_secs(2), async {
        let mut buf = [0; 2048];
        let (n, client) = proxy.recv_from(&mut buf).await.unwrap();
        proxy.send_to(&buf[..n], host_addr).await.unwrap();
        loop {
            let (n, src) = proxy.recv_from(&mut buf).await.unwrap();
            if src == host_addr {
                proxy.send_to(&buf[..n], client).await.unwrap();
                break;
            }
        }
        let (_, src) = proxy.recv_from(&mut buf).await.unwrap();
        assert_eq!(src, client);
        client
    })
    .await
    .expect("exchange a challenge on the new socket");
    check(4).await;
    assert_eq!(
        session.telemetry.read().unwrap().link_kind,
        LinkProfileKind::LanDirect
    );

    let live = &session;
    let wait_for_profile = |kind| async move {
        timeout(Duration::from_secs(3), async {
            while live.telemetry.read().unwrap().link_kind != kind {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("host must confirm live profile change");
    };
    let check_preset = |profile: LinkProfile| {
        assert_eq!(
            session
                .active_link_profile
                .read()
                .unwrap()
                .max_udp_payload_bytes,
            profile.max_udp_payload_bytes
        );
        session.reconfigure_preset(ScenePreset::FpsEsports);
        assert_eq!(
            session
                .active_video_config
                .read()
                .unwrap()
                .target_bitrate_kbps,
            profile.default_bitrate_kbps
        );
    };

    let proxy = Arc::new(proxy);
    let relay = proxy.clone();
    let mute = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let paused = mute.clone();
    let forward = tokio::spawn(async move {
        let mut buf = [0; 2048];
        loop {
            let (n, src) = relay.recv_from(&mut buf).await.unwrap();
            let dest = if src == host_addr {
                client_addr
            } else {
                assert_eq!(src, client_addr);
                if paused.load(std::sync::atomic::Ordering::Acquire) {
                    continue;
                }
                host_addr
            };
            relay.send_to(&buf[..n], dest).await.unwrap();
        }
    });
    wait_for_profile(LinkProfileKind::TailscaleP2p).await;
    check(5).await;
    check_preset(LinkProfile::tailscale_p2p());
    let send_held = |pressed| {
        session.send_discrete(DiscreteEventKind::Key {
            hid_usage: 0x1c,
            pressed,
        });
        session.send_discrete(DiscreteEventKind::MouseButton { button: 1, pressed });
    };
    let inputs = &recorder;
    let wait_for_inputs = |count| async move {
        timeout(Duration::from_secs(1), async {
            while inputs.keys.lock().unwrap().len() < count
                || inputs.buttons.lock().unwrap().len() < count
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("held keys and buttons must reach the host without another input");
    };
    send_held(true);
    wait_for_inputs(1).await;
    // Restore the original mapping after the bounded retries expire
    // but before the two-second stall check can replace the socket.
    mute.store(true, std::sync::atomic::Ordering::Release);
    send_held(false);
    tokio::time::sleep(Duration::from_millis(1300)).await;
    mute.store(false, std::sync::atomic::Ordering::Release);
    wait_for_inputs(2).await;
    assert_eq!(
        *recorder.keys.lock().unwrap(),
        [(0x1c, true), (0x1c, false)]
    );
    assert!(!recorder.buttons.lock().unwrap()[1].1);
    recorder.keys.lock().unwrap().clear();
    recorder.buttons.lock().unwrap().clear();
    send_held(true);
    wait_for_inputs(1).await;
    forward.abort();
    assert!(forward.await.unwrap_err().is_cancelled());

    // Lose only the upstream mapping. Keep forwarding authenticated
    // video, so packet counts alone would leave input stuck indefinitely.
    send_held(false);
    let mut downstream = 0;
    timeout(Duration::from_secs(6), async {
        let mut buf = [0; 2048];
        loop {
            let (n, src) = proxy.recv_from(&mut buf).await.unwrap();
            if src == host_addr {
                proxy.send_to(&buf[..n], client_addr).await.unwrap();
                downstream += 1;
            } else if src != client_addr {
                break;
            }
        }
    })
    .await
    .expect("fresh socket despite continuous video");
    assert!(downstream > 5);
    // The candidate retries its unanswered probe. Complete its handoff,
    // then break both directions to exercise full loss independently.
    let (forwarding, one_way_addr) = replace_mapping(proxy.clone(), client_addr, host_addr).await;
    wait_for_inputs(2).await;
    check(10).await;
    forwarding.abort();
    assert!(forwarding.await.unwrap_err().is_cancelled());

    let (forwarding, rebound_addr) = replace_mapping(proxy.clone(), one_way_addr, host_addr).await;
    check(6).await;
    assert_eq!(
        *recorder.keys.lock().unwrap(),
        [(0x1c, true), (0x1c, false)]
    );
    let buttons = recorder.buttons.lock().unwrap().clone();
    assert_eq!(buttons.len(), 2);
    assert!(buttons[0].1 && !buttons[1].1);
    assert_eq!(buttons[0].0, buttons[1].0);
    assert_eq!(
        session.telemetry.read().unwrap().link_kind,
        LinkProfileKind::TailscaleP2p
    );
    forwarding.abort();
    assert!(forwarding.await.unwrap_err().is_cancelled());

    // The last successful handoff reset the 2s stall check. A route change
    // should trigger a new probe before that timer fires.
    session.notify_network_changed();
    let (forwarding, _) = timeout(
        Duration::from_secs(1),
        replace_mapping(proxy, rebound_addr, host_addr),
    )
    .await
    .expect("network change should wake the receiver");
    check(9).await;
    assert_eq!(
        session.telemetry.read().unwrap().link_kind,
        LinkProfileKind::TailscaleP2p
    );
    forwarding.abort();
    assert!(forwarding.await.unwrap_err().is_cancelled());

    // Supersede a silent candidate without waiting for an old-path datagram.
    let silent = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    session.migrate_udp_path(
        silent.local_addr().unwrap(),
        LinkProfile::tailscale_derp(None),
    );
    timeout(Duration::from_secs(1), silent.recv_from(&mut [0; 2048]))
        .await
        .expect("probe the superseded address")
        .unwrap();
    session.migrate_udp_path(host_addr, LinkProfile::lan_direct());
    wait_for_profile(LinkProfileKind::LanDirect).await;
    check(7).await;
    check_preset(LinkProfile::lan_direct());

    // The Host can accept our response just as the new downlink fails.
    // Keep forwarding uplink probes, but discard all subsequent replies.
    lose_downlink(&session, host_addr).await;
    check(8).await;
    assert_eq!(
        session.telemetry.read().unwrap().link_kind,
        LinkProfileKind::LanDirect
    );
    session.disconnect();
    running.shutdown().await;
}

async fn replace_mapping(
    proxy: Arc<UdpSocket>,
    client_addr: SocketAddr,
    host_addr: SocketAddr,
) -> (tokio::task::JoinHandle<()>, SocketAddr) {
    // Simulate a NAT losing the active mapping. The destination is unchanged
    // and TCP remains up. Only a fresh client source port can get through.
    let rebound = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (n, new_client, buf) = timeout(Duration::from_secs(6), async {
        let mut buf = [0; 2048];
        loop {
            let (n, src) = proxy.recv_from(&mut buf).await.unwrap();
            if src != client_addr && src != host_addr {
                break (n, src, buf);
            }
        }
    })
    .await
    .expect("automatically rebind a stalled UDP socket");
    rebound.send_to(&buf[..n], host_addr).await.unwrap();
    let forwarding = tokio::spawn(async move {
        let mut down = [0; 2048];
        let mut up = [0; 2048];
        loop {
            tokio::select! {
                received = proxy.recv_from(&mut up) => {
                    let (n, src) = received.unwrap();
                    if src == new_client {
                        rebound.send_to(&up[..n], host_addr).await.unwrap();
                    }
                }
                received = rebound.recv_from(&mut down) => {
                    let (n, src) = received.unwrap();
                    assert_eq!(src, host_addr);
                    proxy.send_to(&down[..n], new_client).await.unwrap();
                }
            }
        }
    });
    (forwarding, new_client)
}

async fn lose_downlink(session: &ActiveClientSession, host_addr: SocketAddr) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    session.migrate_udp_path(socket.local_addr().unwrap(), LinkProfile::tailscale_p2p());
    let mut buf = [0; 2048];
    let (_, client) = timeout(Duration::from_secs(1), socket.peek_from(&mut buf))
        .await
        .expect("candidate must be probed")
        .unwrap();
    let mut from_host = 0;
    let _ = timeout(Duration::from_millis(3100), async {
        loop {
            let (n, src) = socket.recv_from(&mut buf).await.unwrap();
            if src == client {
                socket.send_to(&buf[..n], host_addr).await.unwrap();
            } else {
                assert_eq!(src, host_addr);
                from_host += 1;
                if from_host == 1 {
                    socket.send_to(&buf[..n], client).await.unwrap();
                }
            }
        }
    })
    .await;
    assert!(
        from_host > 1,
        "must lose real Host traffic after the challenge"
    );
}
