use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use prismlink_client_core::{ConnectOptions, ConnectOutcome, connect_to_host};
use prismlink_host_core::{
    HostConfig, HostError, HostServer, InputInjector, PipelineStep, VideoPipeline,
    VideoPipelineFactory,
};
use prismlink_media_common::{
    DisplayInfo, EncodedPacket, EncoderCapability, MouseButton, ScenePreset, StreamVideoConfig,
    VideoCodec,
};
use prismlink_protocol::{IdentityKeypair, LinkProfile, LinkProfileKind, proto::PlatformOs};
use prismlink_relay::{RelayConfig, start_relay_server};

struct DummyPipeline {
    frame_id: u32,
    codec: VideoCodec,
}

impl VideoPipeline for DummyPipeline {
    fn backend_name(&self) -> &'static str {
        "dummy-relay-test"
    }

    fn list_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        Ok(vec![DisplayInfo {
            display_id: 0,
            name: "RelayTestDisplay".into(),
            width: 1280,
            height: 720,
            refresh_mhz: 60_000,
            primary: true,
            hdr_capable: false,
            virtual_display: false,
        }])
    }

    fn reconfigure(&mut self, cfg: StreamVideoConfig) -> Result<(), HostError> {
        self.codec = cfg.codec;
        Ok(())
    }

    fn step(&mut self, _timeout: Duration, force_idr: bool) -> Result<PipelineStep, HostError> {
        std::thread::sleep(Duration::from_millis(8));
        self.frame_id = self.frame_id.wrapping_add(1);
        Ok(PipelineStep::Encoded(EncodedPacket {
            frame_id: self.frame_id,
            capture_ts_us: u64::from(self.frame_id) * 8_000,
            stream_id: 0,
            codec: self.codec,
            is_idr: force_idr || self.frame_id == 1 || self.frame_id.is_multiple_of(30),
            has_codec_config: self.frame_id == 1,
            is_software_encoder: false,
            capture_duration_us: 400,
            convert_duration_us: 200,
            encode_duration_us: 900,
            payload: Bytes::from(vec![0xAB; 2400]),
        }))
    }

    fn update_bitrate(&mut self, _bitrate_kbps: u32) -> Result<(), HostError> {
        Ok(())
    }
}

struct DummyFactory;
impl VideoPipelineFactory for DummyFactory {
    fn probe_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        Ok(vec![DisplayInfo {
            display_id: 0,
            name: "RelayTestDisplay".into(),
            width: 1280,
            height: 720,
            refresh_mhz: 60_000,
            primary: true,
            hdr_capable: false,
            virtual_display: false,
        }])
    }

    fn probe_encoder_capabilities(&self) -> Vec<EncoderCapability> {
        vec![EncoderCapability {
            codec: VideoCodec::H264,
            hardware_accelerated: true,
            supports_hdr10: false,
            supports_yuv444: false,
            supports_sw_yuv444: false,
            max_width: 3840,
            max_height: 2160,
            max_fps: 120,
            backend_label: "dummy-relay-test".into(),
        }]
    }

    fn create_pipeline(&self, cfg: StreamVideoConfig) -> Result<Box<dyn VideoPipeline>, HostError> {
        Ok(Box::new(DummyPipeline {
            frame_id: 0,
            codec: cfg.codec,
        }))
    }
}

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
async fn live_relay_tunnel_end_to_end_path_migration_and_30s_session_resume() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            "info,prismlink_host_core=debug,prismlink_client_core=debug,prismlink_relay=debug",
        )
        .try_init();
    let relay_key = "phase10b-relay-e2e-secret".to_owned();
    let relay = start_relay_server(RelayConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        relay_key: Some(relay_key.clone()),
        ..RelayConfig::default()
    })
    .await
    .unwrap();

    let tmp = std::env::temp_dir().join(format!("prismlink-relay-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let mut host_cfg = HostConfig {
        host_name: "RelayE2E-Host".into(),
        bind_ip: "127.0.0.1".parse().unwrap(),
        tcp_port: 0,
        udp_port: 0,
        enable_mdns: false,
        enable_webrtc_gateway: false,
        enable_admin_http: false,
        issue_pin_on_start: true,
        test_pattern: true,
        data_dir: tmp.clone(),
        ..HostConfig::default()
    };
    host_cfg.require_pin_always = true;

    let mut persisted = prismlink_host_core::PersistedHostSettings::from_host_config(&host_cfg);
    // A valid admin ceiling below the ordinary LAN minimum must also work
    // across a profile switch. Use a non-default parity floor on both paths.
    persisted.max_bitrate_kbps = 10_000;
    persisted.fec_mode = "manual".into();
    persisted.fec_min_parity_percent = 13;
    persisted.relay_server = Some(relay.tcp_addr.to_string());
    persisted.relay_key = Some(relay_key.clone());
    persisted.save_atomic(&tmp.join("host.toml")).unwrap();

    let server = HostServer::new(
        host_cfg,
        PlatformOs::Linux,
        Arc::new(DummyFactory),
        Arc::new(NoopInput),
    )
    .unwrap()
    .start()
    .await
    .unwrap();
    let host_id = server.host_id;

    let pin = server.issue_pin().pin;
    // Wait up to 3s for Host's background relay registrar to complete registration
    for _ in 0..30 {
        if let Ok(Some(rec)) = prismlink_net::lookup_host_via_relay(
            relay.tcp_addr,
            Some(&relay_key),
            &host_id.to_string(),
        )
        .await
            && rec.relay_tunnel_available
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // 1. Connect EXCLUSIVELY via zero-knowledge prismlink-relay (empty direct candidates!)
    let client_kp = IdentityKeypair::generate();
    let mut opts = ConnectOptions::direct_lan(
        server.tcp_addr,
        server.udp_addr.port(),
        ScenePreset::FpsEsports,
    );
    opts.candidates.clear(); // force pure RelayTunnel path
    opts.expected_host_id = Some(host_id);
    opts.pairing_pin = Some(pin);
    opts.relay_server = Some(relay.tcp_addr.to_string());
    opts.relay_key = Some(relay_key.clone());
    opts.preferred_codec = VideoCodec::H264;
    opts.target_width = 1280;
    opts.target_height = 720;
    opts.target_fps = 60;

    let sess = match connect_to_host(&client_kp, opts.clone()).await.unwrap() {
        ConnectOutcome::Connected(s) => s,
        ConnectOutcome::PinRequired { .. } => panic!("unexpected PinRequired with valid PIN"),
    };
    assert_eq!(sess.link_profile.kind, LinkProfileKind::RelayTunnel);
    assert_eq!(sess.link_profile.max_udp_payload_bytes, 1150);

    // 2. Receive live encrypted video frames over zero-knowledge PLRY UDP relay!
    let frame1 = sess
        .video_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("must receive relayed AES-128-GCM video frame over prismlink-relay");
    assert_eq!(frame1.payload.len(), 2400);

    tokio::time::timeout(Duration::from_secs(2), async {
        while sess.active_link_profile.read().unwrap().max_bitrate_kbps != 10_000 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("initial relay link must reflect the configured ceiling");
    assert_eq!(
        sess.active_link_profile
            .read()
            .unwrap()
            .base_fec_ratio_permille,
        130
    );

    // Let the direct candidate complete its challenge, then lose its downlink.
    // Egress must return to this session's existing relay before we retry.
    let proxy = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    sess.migrate_udp_path(proxy.local_addr().unwrap(), LinkProfile::lan_direct());
    let mut buf = [0; 2048];
    tokio::time::timeout(Duration::from_secs(2), async {
        let (len, client) = proxy.recv_from(&mut buf).await.unwrap();
        proxy.send_to(&buf[..len], server.udp_addr).await.unwrap();
        let mut saw_challenge = false;
        loop {
            let (len, src) = proxy.recv_from(&mut buf).await.unwrap();
            if src == client {
                proxy.send_to(&buf[..len], server.udp_addr).await.unwrap();
            } else {
                assert_eq!(src, server.udp_addr);
                if saw_challenge {
                    break;
                }
                proxy.send_to(&buf[..len], client).await.unwrap();
                saw_challenge = true;
            }
        }
    })
    .await
    .expect("direct candidate should receive Host traffic after validation");
    tokio::time::sleep(Duration::from_millis(2300)).await;
    while sess.video_rx.try_recv().is_ok() {}
    let restored = sess
        .video_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("relay must deliver fresh frames after direct downlink loss");
    assert!(restored.frame_id > frame1.frame_id);
    assert_eq!(
        sess.telemetry.read().unwrap().link_kind,
        LinkProfileKind::RelayTunnel
    );

    // 3. Seamless mid-session roaming: migrate UDP path live from RelayTunnel (1150B) -> LanDirect (1420B)!
    sess.migrate_udp_path(server.udp_addr, LinkProfile::lan_direct());
    let mut migrated = false;
    for _ in 0..40 {
        if sess.telemetry.read().unwrap().link_kind == LinkProfileKind::LanDirect
            && sess.telemetry.read().unwrap().max_udp_payload_bytes == 1420
        {
            migrated = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        migrated,
        "client must apply live LinkProfileUpdate to LanDirect (1420B)"
    );

    let profile = sess.active_link_profile.read().unwrap().clone();
    assert_eq!(profile.min_bitrate_kbps, 10_000);
    assert_eq!(profile.max_bitrate_kbps, 10_000);
    assert_eq!(profile.base_fec_ratio_permille, 130);
    sess.reconfigure_preset(ScenePreset::FpsEsports);
    assert_eq!(
        sess.active_video_config.read().unwrap().target_bitrate_kbps,
        10_000
    );
    sess.reconfigure_bitrate_kbps(80_000);
    assert_eq!(
        sess.active_video_config.read().unwrap().target_bitrate_kbps,
        10_000
    );

    // Confirm post-migration frames still flow directly!
    while sess.video_rx.try_recv().is_ok() {}
    let _frame_after_roam = sess
        .video_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("must keep receiving video frames seamlessly after mid-session UDP migration");

    // 4. Test seamless 30-second session resume token (using an unexpected drop without PIN)
    let (resume_sid, resume_tok) = sess.resume_credentials();
    assert_ne!(resume_sid, 0);
    assert_eq!(resume_tok.len(), 32);

    // Drop client session without calling `disconnect()` (simulates abrupt TCP drop during network handoff)
    drop(sess);
    tokio::time::sleep(Duration::from_millis(150)).await;

    // 4a. Before revoking the device, valid 30s resume_token allows seamless reconnect without PIN!
    let mut resume_opts = ConnectOptions::direct_lan(
        server.tcp_addr,
        server.udp_addr.port(),
        ScenePreset::FpsEsports,
    );
    resume_opts.expected_host_id = Some(host_id);
    resume_opts.pairing_pin = None;
    resume_opts.resume_session_id = resume_sid;
    resume_opts.resume_token = resume_tok.clone();
    resume_opts.preferred_codec = VideoCodec::H264;
    let resumed_sess = match connect_to_host(&client_kp, resume_opts).await.unwrap() {
        ConnectOutcome::Connected(s) => s,
        ConnectOutcome::PinRequired { .. } => {
            panic!(
                "30s session resume token should bypass PIN/re-approval while device remains trusted"
            )
        }
    };
    let _frame_resumed = resumed_sess
        .video_rx
        .recv_timeout(Duration::from_secs(3))
        .expect("resumed session must stream immediately");
    let (resume_sid2, resume_tok2) = resumed_sess.resume_credentials();
    drop(resumed_sess);
    tokio::time::sleep(Duration::from_millis(150)).await;

    // 4b. Security (C-1): Revoking the device MUST invalidate 30s session resume tokens immediately!
    assert!(
        server
            .admin_handle()
            .revoke_device(&client_kp.node_id().to_string())
            .unwrap()
    );
    let mut revoked_resume_opts = ConnectOptions::direct_lan(
        server.tcp_addr,
        server.udp_addr.port(),
        ScenePreset::FpsEsports,
    );
    revoked_resume_opts.expected_host_id = Some(host_id);
    revoked_resume_opts.pairing_pin = None;
    revoked_resume_opts.resume_session_id = resume_sid2;
    revoked_resume_opts.resume_token = resume_tok2;
    revoked_resume_opts.preferred_codec = VideoCodec::H264;
    match connect_to_host(&client_kp, revoked_resume_opts)
        .await
        .unwrap()
    {
        ConnectOutcome::PinRequired { .. } => {}
        ConnectOutcome::Connected(_) => {
            panic!("C-1 violation: revoked device MUST NOT resume with 30s resume token")
        }
    }

    server.shutdown().await;
    relay.stop();
    let _ = std::fs::remove_dir_all(&tmp);
}
