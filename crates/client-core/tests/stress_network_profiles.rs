use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use prismlink_client_core::{
    ConnectOptions, ConnectOutcome, MouseCoalescer, VideoReceiveEngine, connect_to_host,
};
use prismlink_host_core::{
    CreatedVirtualDisplay, HostConfig, HostError, HostServer, InputInjector,
    TestPatternPipelineFactory, VideoPipelineFactory, VirtualDisplayBackend, VirtualDisplaySpec,
};
use prismlink_media_common::{
    AbrController, AudioChannelLayout, AudioJitterDecoder, AudioPcmFrame, DisplayInfo,
    EncodedAudioPacket, MouseButton, NetworkTelemetry, OpusAudioEncoder, ScenePreset, VideoCodec,
};
use prismlink_protocol::proto::PlatformOs;
use prismlink_protocol::{
    ChannelId, IdentityKeypair, LinkProfile, LinkProfileKind, SessionRole, UdpCipherSession,
    UdpPacketType, UdpSessionSecrets, VideoFecShard, VideoFrameFecDecoder, VideoFrameFecEncoder,
};

struct NoopInput;

impl InputInjector for NoopInput {
    fn move_mouse_relative(&self, _dx: f32, _dy: f32) -> Result<(), HostError> {
        Ok(())
    }
    fn move_mouse_absolute(&self, _x: f32, _y: f32, _d: u32) -> Result<(), HostError> {
        Ok(())
    }
    fn mouse_button(&self, _b: MouseButton, _p: bool) -> Result<(), HostError> {
        Ok(())
    }
    fn mouse_scroll(&self, _dx: f32, _dy: f32) -> Result<(), HostError> {
        Ok(())
    }
    fn key_event(&self, _hid: u16, _p: bool) -> Result<(), HostError> {
        Ok(())
    }
    fn inject_utf8_text(&self, _text: &str) -> Result<(), HostError> {
        Ok(())
    }
}

struct MockVirtualDisplayBackend {
    created_specs: Mutex<Vec<VirtualDisplaySpec>>,
    destroyed_ids: Mutex<Vec<u32>>,
    next_id: AtomicU32,
}

impl MockVirtualDisplayBackend {
    fn new() -> Self {
        Self {
            created_specs: Mutex::new(Vec::new()),
            destroyed_ids: Mutex::new(Vec::new()),
            next_id: AtomicU32::new(1),
        }
    }
}

impl VirtualDisplayBackend for MockVirtualDisplayBackend {
    fn is_supported(&self) -> bool {
        true
    }

    fn create_virtual_display(
        &self,
        spec: VirtualDisplaySpec,
    ) -> Result<CreatedVirtualDisplay, HostError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.created_specs.lock().unwrap().push(spec.clone());
        let vd_factory: Arc<dyn VideoPipelineFactory> = Arc::new(TestPatternPipelineFactory::new(
            spec.width,
            spec.height,
            (spec.refresh_mhz / 1000).clamp(30, 240),
        ));
        Ok(CreatedVirtualDisplay {
            display: DisplayInfo {
                display_id: id,
                name: format!("Mock-VD-{id}"),
                width: spec.width,
                height: spec.height,
                refresh_mhz: spec.refresh_mhz,
                hdr_capable: spec.hdr,
                primary: false,
                virtual_display: true,
            },
            override_video_factory: Some(vd_factory),
        })
    }

    fn destroy_virtual_display(&self, display_id: u32) -> Result<(), HostError> {
        self.destroyed_ids.lock().unwrap().push(display_id);
        Ok(())
    }
}

fn make_cipher_pair(profile: &LinkProfile) -> (UdpCipherSession, UdpCipherSession) {
    let secrets = UdpSessionSecrets {
        session_id: 0xABCD_1234_5678_90EF,
        c2s_key: [0x11; 16],
        s2c_key: [0x22; 16],
        c2s_nonce_salt: [0x33; 4],
        s2c_nonce_salt: [0x44; 4],
    };
    (
        UdpCipherSession::new(SessionRole::Host, &secrets, profile),
        UdpCipherSession::new(SessionRole::Client, &secrets, profile),
    )
}

/// Deterministic xorshift64 PRNG so stress tests are 100% reproducible.
struct DetRng(u64);

impl DetRng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn chance_percent(&mut self, pct: u64) -> bool {
        (self.next_u64() % 100) < pct
    }
}

/// Strict MTU invariant + RS-FEC recovery + PLI self-healing across all 3 Link Profiles:
/// - LAN Direct: EVERY encrypted UDP datagram strictly `<= 1420B`
/// - Tailscale P2P: EVERY encrypted UDP datagram strictly `<= 1180B` (5% random + 3-pkt burst loss)
/// - Tailscale DERP: EVERY encrypted UDP datagram strictly `<= 1150B` (15% loss + 60ms RTT + 4ms mouse + ABR downshift)
#[test]
fn stress_all_three_link_profiles_strict_mtu_fec_recovery_and_abr() {
    let profiles: Vec<(LinkProfile, usize, u64, bool, u32, u32)> = vec![
        // (profile, strict_max_udp_bytes, loss_pct, inject_burst_3, abr_min_kbps, abr_max_kbps)
        (LinkProfile::lan_direct(), 1420, 0, false, 15_000, 150_000),
        (LinkProfile::tailscale_p2p(), 1180, 5, true, 10_000, 60_000),
        (
            LinkProfile::tailscale_derp(Some("sin".to_owned())),
            1150,
            15,
            false,
            5_000,
            15_000,
        ),
    ];

    for (profile, max_wire_bytes, loss_pct, burst3, abr_min, abr_max) in profiles {
        let kind = profile.kind;
        assert_eq!(
            profile.max_udp_payload_bytes, max_wire_bytes,
            "LinkProfile {kind:?} MTU mismatch"
        );

        let (mut host_cipher, mut client_cipher) = make_cipher_pair(&profile);
        let mut rx_engine = VideoReceiveEngine::new();
        let mut rng = DetRng(0xDEAD_BEEF_CAFE_0001 ^ (max_wire_bytes as u64));

        // Verify mouse coalescing interval tracks Link Profile
        let mut coalescer = MouseCoalescer::from_profile(&profile);
        let t0 = Instant::now();
        assert!(coalescer.push(t0, 1, 0).is_some());
        match kind {
            LinkProfileKind::LanDirect => {
                assert!(
                    coalescer
                        .push(t0 + Duration::from_micros(1000), 1, 0)
                        .is_some()
                );
            }
            LinkProfileKind::TailscaleP2p | LinkProfileKind::RelayP2p => {
                assert!(
                    coalescer
                        .push(t0 + Duration::from_micros(1000), 1, 0)
                        .is_none()
                );
                assert!(
                    coalescer
                        .push(t0 + Duration::from_micros(2000), 1, 0)
                        .is_some()
                );
            }
            LinkProfileKind::TailscaleDerp | LinkProfileKind::RelayTunnel => {
                assert!(
                    coalescer
                        .push(t0 + Duration::from_micros(3000), 1, 0)
                        .is_none()
                );
                assert!(
                    coalescer
                        .push(t0 + Duration::from_micros(4000), 1, 0)
                        .is_some()
                );
            }
        }

        // Verify ABR bitrate stays strictly inside profile bounds under simulated weak network
        let mut abr = AbrController::new(profile.clone());
        for _ in 0..20 {
            let decision = abr.on_telemetry(NetworkTelemetry {
                rtt_us: if kind == LinkProfileKind::TailscaleDerp {
                    60_000
                } else {
                    18_000
                },
                jitter_us: 20_000,
                packet_loss_permille: (loss_pct * 10) as u16,
                unrecovered_frames: u32::from(loss_pct >= 15),
            });
            assert!(
                (abr_min..=abr_max).contains(&decision.target_bitrate_kbps),
                "ABR target {} outside [{abr_min}, {abr_max}] for {kind:?}",
                decision.target_bitrate_kbps
            );
        }

        let mut total_wire_pkts = 0usize;
        let mut max_observed_wire = 0usize;
        let mut frames_recovered = 0usize;
        let mut pli_triggers = 0usize;
        let mut burst_drop_rem = 0u8;

        // Pump 180 frames (including large 96 KiB 4K IDR keyframes & 18 KiB P-frames)
        for frame_id in 1u32..=180 {
            let is_idr = frame_id == 1 || frame_id.is_multiple_of(30);
            let payload_len = if is_idr { 96 * 1024 } else { 18 * 1024 };
            let mut frame_data = vec![0u8; payload_len];
            for (i, b) in frame_data.iter_mut().enumerate() {
                *b = ((i as u32).wrapping_mul(31).wrapping_add(frame_id) & 0xFF) as u8;
            }

            let fec_permille = match kind {
                LinkProfileKind::LanDirect => 50,
                LinkProfileKind::TailscaleP2p
                | LinkProfileKind::RelayP2p
                | LinkProfileKind::TailscaleDerp
                | LinkProfileKind::RelayTunnel => 200,
            };
            let shards = VideoFrameFecEncoder::encode_frame(
                frame_id,
                u64::from(frame_id) * 8_333,
                0,
                is_idr,
                is_idr,
                &frame_data,
                &profile,
                fec_permille,
            )
            .unwrap();

            for shard in shards {
                let inner_plain = shard.encode_inner_plaintext();
                let (_, wire) = host_cipher
                    .seal_packet(UdpPacketType::EncryptedData, 0, &inner_plain)
                    .unwrap();
                total_wire_pkts += 1;
                max_observed_wire = max_observed_wire.max(wire.len());

                // HARD MTU ASSERTION ON EVERY SINGLE ENCRYPTED UDP DATAGRAM!
                assert!(
                    wire.len() <= max_wire_bytes,
                    "MTU VIOLATION on {kind:?}: encrypted UDP packet {}B exceeded strict ceiling {}B",
                    wire.len(),
                    max_wire_bytes
                );

                // Inject deterministic random + optional 3-packet burst loss
                if burst_drop_rem > 0 {
                    burst_drop_rem -= 1;
                    continue;
                }
                if burst3 && rng.next_u64().is_multiple_of(250) {
                    burst_drop_rem = 2; // drop this packet + next 2 = 3-packet burst
                    continue;
                }
                if loss_pct > 0 && rng.chance_percent(loss_pct) {
                    continue;
                }

                let (_outer, plain) = client_cipher.open_packet(&wire).unwrap();
                assert_eq!(plain[0], ChannelId::VideoDown as u8);
                let parsed_shard = VideoFecShard::decode_inner_plaintext(&plain).unwrap();
                let outcome = rx_engine.ingest_verified_shard(parsed_shard).unwrap();
                pli_triggers += usize::from(outcome.request_idr);
                if let Some(reconstructed) = outcome.frame {
                    assert_eq!(reconstructed.payload.as_slice(), frame_data.as_slice());
                    frames_recovered += 1;
                }
            }
        }

        assert!(total_wire_pkts > 2_000);
        assert!(max_observed_wire <= max_wire_bytes);
        match kind {
            LinkProfileKind::LanDirect => {
                assert_eq!(pli_triggers, 0, "clean LAN must not request a recovery IDR");
                assert_eq!(
                    frames_recovered, 180,
                    "LAN 0% loss must recover 100% frames"
                );
            }
            LinkProfileKind::TailscaleP2p | LinkProfileKind::RelayP2p => {
                assert!(
                    frames_recovered >= 165,
                    "Tailscale P2P 20% RS-FEC must recover >=92% frames under 5%+burst3 loss (got {frames_recovered}/180)"
                );
            }
            LinkProfileKind::TailscaleDerp | LinkProfileKind::RelayTunnel => {
                assert!(pli_triggers > 0, "the seeded DERP losses must exercise PLI");
                assert!(
                    frames_recovered >= 100,
                    "DERP mode must keep streaming and trigger PLI recovery (got {frames_recovered}/180, pli={pli_triggers})"
                );
            }
        }
    }

    // Verify Opus 5.1 surround In-Band FEC & PLC resilience under 10% packet loss
    let mut enc = OpusAudioEncoder::for_layout(AudioChannelLayout::Surround51, 256, 15).unwrap();
    let mut jitter = AudioJitterDecoder::new(AudioChannelLayout::Surround51, 10).unwrap();
    let frame_samples = 480 * 6;
    let pcm: Vec<f32> = (0..frame_samples)
        .map(|i| ((i as f32) * 0.05).sin() * 0.25)
        .collect();
    let mut decoded_frames = 0usize;
    for seq in 1u16..=80 {
        let opus_payload = enc.encode_f32(&pcm).unwrap();
        // Drop every 10th packet to verify Opus In-Band FEC recovery
        if seq.is_multiple_of(10) {
            continue;
        }
        let frames: Vec<AudioPcmFrame> = jitter.push_and_decode(EncodedAudioPacket {
            seq,
            timestamp_48k: u32::from(seq) * 480,
            dtx_silence: false,
            opus_payload,
        });
        decoded_frames += frames.len();
    }
    assert!(decoded_frames >= 75);
    assert!(jitter.packets_fec_recovered >= 5);
}

/// Verifies Phase 5 virtual display lifecycle:
/// `CreateVirtualDisplay` -> hot-restarts `VideoPipeline` onto new virtual display -> immediately
/// emits IDR frame -> `DestroyVirtualDisplay` -> hot-restarts cleanly back onto physical display!
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn virtual_display_hot_restart_emits_immediate_idr_and_cleanly_restores() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "prismlink-vd-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let cfg = HostConfig {
        host_name: "VD-TestHost".into(),
        bind_ip: "127.0.0.1".parse().unwrap(),
        tcp_port: 0,
        udp_port: 0,
        require_pin_always: false,
        data_dir: tmp_dir.clone(),
        enable_mdns: false,
        enable_webrtc_gateway: false,
        test_pattern: true,
        ..HostConfig::default()
    };

    let vd_backend = Arc::new(MockVirtualDisplayBackend::new());
    let server = HostServer::new(
        cfg,
        PlatformOs::Linux,
        Arc::new(TestPatternPipelineFactory::new(1920, 1080, 60)),
        Arc::new(NoopInput),
    )
    .unwrap()
    .with_virtual_display(vd_backend.clone())
    .start()
    .await
    .unwrap();

    let pin = server.issue_pin().pin;
    let client_id = IdentityKeypair::generate();
    let mut opts = ConnectOptions::direct_lan(
        server.tcp_addr,
        server.udp_addr.port(),
        ScenePreset::FpsEsports,
    );
    opts.pairing_pin = Some(pin);
    opts.preferred_codec = VideoCodec::Hevc;
    opts.target_width = 1920;
    opts.target_height = 1080;
    opts.target_fps = 60;

    let sess = match connect_to_host(&client_id, opts).await.unwrap() {
        ConnectOutcome::Connected(s) => s,
        ConnectOutcome::PinRequired { .. } => panic!("unexpected PinRequired"),
    };

    assert!(
        sess.negotiated
            .effective_capabilities
            .as_ref()
            .is_some_and(|c| c.supports_virtual_display),
        "Host with VirtualDisplayBackend must advertise supports_virtual_display=true"
    );

    // 1. Wait for initial physical display frames
    let first = sess.video_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert!(first.is_idr);

    // Advance the receiver's high-water mark before switching. The test pattern embeds
    // its encoder-local frame number after the five-byte Annex-B header. Require the
    // new encoder's FIRST frame, not a later periodic IDR or one from the old encoder.
    let wait_for_switch = |previous: u32| {
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            if let Ok(frame) = sess.video_rx.recv_timeout(Duration::from_millis(200))
                && frame.is_idr
                && frame.payload.get(5..9) == Some(&1u32.to_be_bytes()[..])
            {
                assert!(frame.frame_id > previous);
                return frame.frame_id;
            }
        }
        panic!("new encoder's initial IDR was not delivered after wire frame {previous}")
    };
    let mut previous = first.frame_id;
    for _ in 0..12 {
        previous = sess
            .video_rx
            .recv_timeout(Duration::from_secs(1))
            .unwrap()
            .frame_id;
    }

    // 2. Request a dynamic 4K60 HDR virtual display -> must hot-restart pipeline & emit immediate IDR!
    sess.create_virtual_display(3840, 2160, 60_000, true);

    let virtual_frame = wait_for_switch(previous);
    {
        let specs = vd_backend.created_specs.lock().unwrap();
        assert_eq!(specs.len(), 1);
        assert_eq!(
            (specs[0].width, specs[0].height, specs[0].hdr),
            (3840, 2160, true)
        );
    }

    // 3. Destroy virtual display -> must restore physical display with immediate IDR!
    sess.destroy_virtual_display(1);
    wait_for_switch(virtual_frame);
    assert_eq!(vd_backend.destroyed_ids.lock().unwrap().as_slice(), &[1]);

    sess.disconnect();
    server.shutdown().await;
    let _ = std::fs::remove_dir_all(tmp_dir);
}

/// Long-run 2,000-frame crypto/FEC pipeline + repeated connect/disconnect FD stability test.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn long_run_stability_2000_frames_and_bounded_fd_count() {
    #[cfg(target_os = "linux")]
    fn count_open_fds() -> usize {
        std::fs::read_dir("/proc/self/fd")
            .map(|it| it.count())
            .unwrap_or(0)
    }

    let profile = LinkProfile::tailscale_p2p();
    let (mut hc, mut cc) = make_cipher_pair(&profile);
    let mut dec = VideoFrameFecDecoder::new(8);
    let payload = vec![0x5Au8; 6_000];

    let mut recovered = 0usize;
    for fid in 1u32..=2_000 {
        let shards = VideoFrameFecEncoder::encode_frame(
            fid,
            u64::from(fid) * 8_333,
            0,
            fid == 1,
            fid == 1,
            &payload,
            &profile,
            100,
        )
        .unwrap();
        for s in shards {
            let inner = s.encode_inner_plaintext();
            let (_, wire) = hc
                .seal_packet(UdpPacketType::EncryptedData, 0, &inner)
                .unwrap();
            assert!(wire.len() <= 1180);
            let (_, plain) = cc.open_packet(&wire).unwrap();
            let parsed = VideoFecShard::decode_inner_plaintext(&plain).unwrap();
            if dec.ingest_verified_shard(parsed).unwrap().is_some() {
                recovered += 1;
            }
        }
    }
    assert_eq!(recovered, 2_000);

    // Repeated connect/disconnect cycles asserting zero FD leaks
    let tmp_dir = std::env::temp_dir().join(format!(
        "prismlink-fd-test-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let cfg = HostConfig {
        host_name: "FD-TestHost".into(),
        bind_ip: "127.0.0.1".parse().unwrap(),
        tcp_port: 0,
        udp_port: 0,
        require_pin_always: false,
        data_dir: tmp_dir.clone(),
        enable_mdns: false,
        enable_webrtc_gateway: false,
        test_pattern: true,
        ..HostConfig::default()
    };
    let server = HostServer::new(
        cfg,
        PlatformOs::Linux,
        Arc::new(TestPatternPipelineFactory::new(1280, 720, 60)),
        Arc::new(NoopInput),
    )
    .unwrap()
    .start()
    .await
    .unwrap();

    let client_id = IdentityKeypair::generate();
    let pin = server.issue_pin().pin;

    // First cycle pairs the client identity
    let mut opts = ConnectOptions::direct_lan(
        server.tcp_addr,
        server.udp_addr.port(),
        ScenePreset::FpsEsports,
    );
    opts.pairing_pin = Some(pin);
    opts.target_width = 1280;
    opts.target_height = 720;
    opts.target_fps = 60;
    let first = match connect_to_host(&client_id, opts.clone()).await.unwrap() {
        ConnectOutcome::Connected(s) => s,
        ConnectOutcome::PinRequired { .. } => panic!("unexpected PinRequired"),
    };
    let _ = first.video_rx.recv_timeout(Duration::from_secs(2)).unwrap();
    first.disconnect();
    tokio::time::sleep(Duration::from_millis(80)).await;

    #[cfg(target_os = "linux")]
    let fd_baseline = count_open_fds();

    let mut reconn_opts = opts;
    reconn_opts.pairing_pin = None;
    for _ in 0..5 {
        let sess = match connect_to_host(&client_id, reconn_opts.clone())
            .await
            .unwrap()
        {
            ConnectOutcome::Connected(s) => s,
            ConnectOutcome::PinRequired { .. } => panic!("unexpected PinRequired on reconnect"),
        };
        let _ = sess.video_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        sess.disconnect();
        tokio::time::sleep(Duration::from_millis(60)).await;
    }

    tokio::time::sleep(Duration::from_millis(120)).await;
    #[cfg(target_os = "linux")]
    {
        let fd_after = count_open_fds();
        assert!(
            fd_after <= fd_baseline + 8,
            "FD leak detected across connect/disconnect cycles: baseline={fd_baseline}, after={fd_after}"
        );
    }

    server.shutdown().await;
    let _ = std::fs::remove_dir_all(tmp_dir);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FrameLoss {
    None,
    OneDataShard,
    WholeFrame,
    AllButFirst,
}

#[derive(Default)]
struct MediaWindow {
    sent: u32,
    dropped: u32,
    missing: u32,
}

impl MediaWindow {
    /// Drop shards before reassembly and return the real receiver's keyframe request.
    fn feed_frame(
        &mut self,
        profile: &LinkProfile,
        rx: &mut VideoReceiveEngine,
        frame_id: u32,
        is_idr: bool,
        fec_permille: u16,
        loss: FrameLoss,
    ) -> bool {
        let timestamp = u64::from(frame_id) * 1_000_000 / 60;
        let mut payload = vec![0x5a; if is_idr { 16_000 } else { 6_000 }];
        payload[..4].copy_from_slice(&frame_id.to_le_bytes());
        let shards = VideoFrameFecEncoder::encode_frame(
            frame_id,
            timestamp,
            0,
            is_idr,
            is_idr,
            &payload,
            profile,
            fec_permille,
        )
        .unwrap();

        let mut delivered = false;
        let mut request = false;
        for shard in shards {
            self.sent += 1;
            let slot = u32::from(shard.header.shard_idx);
            let drop_shard = match loss {
                FrameLoss::None => false,
                FrameLoss::OneDataShard => slot == frame_id % u32::from(shard.header.data_shards),
                FrameLoss::WholeFrame => true,
                FrameLoss::AllButFirst => slot != 0,
            };
            if drop_shard {
                self.dropped += 1;
                continue;
            }
            let outcome = rx.ingest_verified_shard(shard).unwrap();
            // An eviction can signal a missing reference without emitting a frame.
            request |= outcome.request_idr;
            if let Some(frame) = outcome.frame {
                assert!(!delivered, "{:?} duplicate frame {frame_id}", profile.kind);
                assert_eq!(frame.frame_id, frame_id);
                assert_eq!(frame.timestamp_us, timestamp);
                assert_eq!(frame.is_idr, is_idr);
                assert_eq!(frame.has_codec_config, is_idr);
                assert_eq!(
                    frame.fec_recovered_shards,
                    usize::from(loss == FrameLoss::OneDataShard)
                );
                assert_eq!(frame.payload, payload);
                delivered = true;
            }
        }
        let recoverable = matches!(loss, FrameLoss::None | FrameLoss::OneDataShard);
        assert_eq!(
            delivered, recoverable,
            "{:?} frame {frame_id}",
            profile.kind
        );
        self.missing += u32::from(!delivered);
        request
    }
}

/// Keep the same receiver, ABR history and frame clock for the entire run. Each round
/// includes a repairable loss, a missing frame, a burst beyond FEC, then clean video.
/// Drive the encoder from the receiver's keyframe requests, not from a fixed GOP.
fn exercise_media_recovery(minimum_per_profile: Duration) {
    const WINDOW: u32 = 12; // 200 ms at 60 fps
    const CLEAN_WINDOWS: u32 = 30;

    for (profile, rtt_us) in [
        (LinkProfile::lan_direct(), 2_000),
        (LinkProfile::tailscale_p2p(), 18_000),
        (LinkProfile::tailscale_derp(None), 60_000),
    ] {
        let kind = profile.kind;
        let ceiling = profile.default_bitrate_kbps;
        let mut abr = AbrController::new_with_initial_bitrate(profile.clone(), ceiling);
        let mut rx = VideoReceiveEngine::new();
        let mut frame_id = 0_u32;
        let mut next_idr = true;
        let mut rounds = 0_u32;
        let mut lost_frames = 0_u32;
        let mut recovered_idrs = 0_u32;
        let mut min_kbps = ceiling;
        let mut peak_fec = profile.base_fec_ratio_permille;
        let start = Instant::now();
        loop {
            let initial_repairs = rx.total_fec_recovered_shards();
            let initial_gaps = rx.unrecovered_frame_gaps();
            for window in 0..3 + CLEAN_WINDOWS {
                let mut sample = MediaWindow::default();
                for index in 0..WINDOW {
                    frame_id += 1;
                    let is_idr = next_idr;
                    let loss = match (window, index) {
                        (0, 3) => FrameLoss::OneDataShard,
                        (1, 2) => FrameLoss::WholeFrame,
                        // Five partial frames exceed the four-frame receive queue.
                        (2, 2..=6) => FrameLoss::AllButFirst,
                        // Both recovery keyframes must survive an extra missing shard.
                        (1, 4) | (2, 7) => {
                            assert!(is_idr, "{kind:?} no recovery keyframe at {frame_id}");
                            recovered_idrs += 1;
                            FrameLoss::OneDataShard
                        }
                        _ => FrameLoss::None,
                    };
                    let request = sample.feed_frame(
                        &profile,
                        &mut rx,
                        frame_id,
                        is_idr,
                        abr.current_fec_permille(),
                        loss,
                    );
                    if matches!((window, index), (1, 3) | (2, 6)) {
                        assert!(request, "{kind:?} no keyframe request at frame {frame_id}");
                    } else if window != 2 || !(2..=7).contains(&index) {
                        assert!(!request, "{kind:?} unexpected request at frame {frame_id}");
                    }
                    // Coalesce evictions reported while already assembling the repair IDR.
                    next_idr = request && !is_idr;
                }

                assert_eq!(
                    rx.take_dropped_incomplete_frames(),
                    if window == 2 { 5 } else { 0 }
                );
                lost_frames += sample.missing;
                let previous = abr.current_bitrate_kbps();
                let decision = abr.on_telemetry(NetworkTelemetry {
                    rtt_us,
                    jitter_us: 500,
                    packet_loss_permille: (sample.dropped * 1000 / sample.sent) as u16,
                    unrecovered_frames: sample.missing,
                });
                assert_eq!(decision.request_idr, sample.missing > 0);
                next_idr |= decision.request_idr;
                min_kbps = min_kbps.min(decision.target_bitrate_kbps);
                peak_fec = peak_fec.max(decision.fec_ratio_permille);
                assert!(
                    (profile.min_bitrate_kbps..=ceiling).contains(&decision.target_bitrate_kbps)
                );
                assert!(
                    (profile.base_fec_ratio_permille..=profile.max_fec_ratio_permille)
                        .contains(&decision.fec_ratio_permille)
                );
                if sample.missing > 0 {
                    assert!(
                        decision.target_bitrate_kbps < previous,
                        "{kind:?} no backoff"
                    );
                }
                if window == 2 {
                    assert!(decision.fec_ratio_permille > profile.base_fec_ratio_permille);
                }
            }

            assert_eq!(rx.total_fec_recovered_shards() - initial_repairs, 3);
            assert!(rx.unrecovered_frame_gaps() > initial_gaps);
            assert_eq!(
                abr.current_bitrate_kbps(),
                ceiling,
                "{kind:?} failed to ramp back up"
            );
            assert_eq!(abr.current_fec_permille(), profile.base_fec_ratio_permille);
            rounds += 1;
            if start.elapsed() >= minimum_per_profile {
                break;
            }
        }
        assert_eq!(lost_frames, rounds * 6);
        assert_eq!(recovered_idrs, rounds * 2);
        eprintln!(
            "{kind:?} elapsed={:.2?} rounds={rounds} frames={frame_id} lost={lost_frames} fec_repaired={} recovery_idrs={recovered_idrs} min_kbps={min_kbps} final_kbps={ceiling} peak_fec_permille={peak_fec}",
            start.elapsed(),
            rx.total_fec_recovered_shards(),
        );
    }
}

#[test]
fn media_loss_recovery_all_profiles() {
    exercise_media_recovery(Duration::ZERO);
}

/// Offline wall-clock soak. Run with `cargo test --locked -p prismlink-client-core
/// --test stress_network_profiles media_loss_recovery_soak -- --exact --ignored --nocapture`.
/// Frames run as fast as possible. Set PRISMLINK_MEDIA_SOAK_SECS for seconds per profile.
#[test]
#[ignore = "sustained offline media loss and recovery, 60 seconds per profile by default"]
fn media_loss_recovery_soak() {
    let seconds = std::env::var("PRISMLINK_MEDIA_SOAK_SECS")
        .map(|value| value.parse::<u64>().expect("expected seconds per profile"))
        .unwrap_or(60);
    assert!(seconds > 0, "soak duration must be positive");
    exercise_media_recovery(Duration::from_secs(seconds));
}
