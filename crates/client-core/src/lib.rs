pub mod client_settings;
pub mod connector;
pub mod error;
pub mod ffi;
pub mod known_hosts;
pub mod session;
pub mod telemetry;

pub use client_settings::{
    ChromaPreference, ClientAudioSettings, ClientCameraSettings, ClientClipboardSettings,
    ClientFileTransferSettings, ClientHotkeySettings, ClientInputSettings, ClientPresetMode,
    ClientProfile, ClientSessionSettings, ClientSettings, ClientUiSettings, ClientVideoSettings,
    ClipboardDirection, CodecPreference, CursorMode, DecoderPreference, DisplayWindowMode,
    HostOverrideSettings, HotkeyProfile, KeyChord, MicInputMode, MouseMode,
    RenderBackendPreference, ResolutionMode, ScaleMode, ShortcutCaptureScope,
    default_client_settings_path, default_downloads_dir,
};

pub use connector::{
    ActiveClientSession, AudioReferenceTap, ClientClipboardEvent, ClientCommand,
    ClientFileTransferEvent, ClientPowerResult, ConnectOptions, ConnectOutcome, connect_to_host,
};
pub use error::ClientError;
pub use ffi::{FfiClientSummary, client_core_summary};
pub use known_hosts::{
    KnownHostEntry, KnownHostStore, UnifiedHostCard, discover_unified_hosts, wake_host_wol,
};
pub use session::{
    ClientCore, ClientSessionState, MouseCoalescer, VideoIngestOutcome, VideoReceiveEngine,
    VoiceAecPipeline,
};
pub use telemetry::{LatencyWaterfall, TelemetryHudModel, ThrottledNumericReadout};

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use prismlink_host_core::{
        HostConfig, HostError, HostServer, InputInjector, TestPatternPipelineFactory,
    };
    use prismlink_media_common::{HighFreqInputRecord, MouseButton, ScenePreset};
    use prismlink_protocol::{
        DiscreteEventKind, IdentityKeypair, LinkProfile, LinkProfileKind, VideoFrameFecEncoder,
        proto::PlatformOs,
    };

    use super::*;

    #[derive(Default)]
    struct RecordingInputInjector {
        relative_moves: Mutex<Vec<(f32, f32)>>,
        keys: Mutex<Vec<(u16, bool)>>,
        buttons: Mutex<Vec<(MouseButton, bool)>>,
        utf8_texts: Mutex<Vec<String>>,
    }

    impl InputInjector for RecordingInputInjector {
        fn move_mouse_relative(&self, dx: f32, dy: f32) -> Result<(), HostError> {
            self.relative_moves.lock().unwrap().push((dx, dy));
            Ok(())
        }

        fn move_mouse_absolute(&self, _nx: f32, _ny: f32, _d: u32) -> Result<(), HostError> {
            Ok(())
        }

        fn mouse_button(&self, button: MouseButton, pressed: bool) -> Result<(), HostError> {
            self.buttons.lock().unwrap().push((button, pressed));
            Ok(())
        }

        fn mouse_scroll(&self, _dx: f32, _dy: f32) -> Result<(), HostError> {
            Ok(())
        }

        fn key_event(&self, hid_usage: u16, pressed: bool) -> Result<(), HostError> {
            self.keys.lock().unwrap().push((hid_usage, pressed));
            Ok(())
        }

        fn inject_utf8_text(&self, text: &str) -> Result<(), HostError> {
            self.utf8_texts.lock().unwrap().push(text.to_owned());
            Ok(())
        }
    }

    #[test]
    fn mouse_coalescer_adapts_to_link_profile_intervals() {
        let ts_p2p = LinkProfile::tailscale_p2p(); // 1750 us
        let mut coalescer = MouseCoalescer::from_profile(&ts_p2p);
        let t0 = Instant::now();

        assert_eq!(
            coalescer.push(t0, 5, -3),
            Some(HighFreqInputRecord::RelativeMouse { dx: 5, dy: -3 })
        );
        assert_eq!(coalescer.push(t0 + Duration::from_micros(500), 4, 2), None);
        assert_eq!(
            coalescer.push(t0 + Duration::from_micros(1200), 6, -1),
            None
        );
        assert_eq!(
            coalescer.push(t0 + Duration::from_micros(1800), 1, 0),
            Some(HighFreqInputRecord::RelativeMouse { dx: 11, dy: 1 })
        );
    }

    #[test]
    fn video_receive_engine_triggers_pli_on_frame_gap_and_not_on_idr() {
        let profile = LinkProfile::lan_direct();
        let mut rx = VideoReceiveEngine::new();

        for s in
            VideoFrameFecEncoder::encode_frame(1, 1000, 0, true, true, b"frame1-idr", &profile, 50)
                .unwrap()
        {
            let out = rx.ingest_verified_shard(s).unwrap();
            if let Some(f) = out.frame {
                assert_eq!(f.frame_id, 1);
                assert!(!out.request_idr);
            }
        }

        let mut saw_pli = false;
        for s in
            VideoFrameFecEncoder::encode_frame(3, 3000, 0, false, false, b"frame3-p", &profile, 50)
                .unwrap()
        {
            let out = rx.ingest_verified_shard(s).unwrap();
            if out.frame.is_some() {
                saw_pli = out.request_idr;
            }
        }
        assert!(saw_pli);
        assert_eq!(rx.unrecovered_frame_gaps(), 1);
    }

    #[test]
    fn telemetry_hud_model_zero_alloc_ring_and_throttling() {
        let mut hud = TelemetryHudModel::new(LinkProfileKind::LanDirect, 1420);
        for i in 0..140 {
            hud.push_frame_time_ms(8.0 + (i % 2) as f32 * 0.5);
        }
        assert_eq!(hud.sample_count(), 120);
        let mut ordered = [0.0f32; TelemetryHudModel::DEFAULT_HISTORY_LEN];
        assert_eq!(hud.copy_ordered_samples(&mut ordered), 120);

        let t0 = Instant::now();
        let r1 = hud.throttled_readout(t0);
        hud.fps = 240.0;
        // Within 125ms throttle window -> returns cached value
        let r2 = hud.throttled_readout(t0 + Duration::from_millis(50));
        assert_eq!(r1.fps, r2.fps);
        // After 125ms throttle window -> updates numeric readout
        let r3 = hud.throttled_readout(t0 + Duration::from_millis(130));
        assert_eq!(r3.fps, 240.0);

        hud.waterfall = LatencyWaterfall {
            capture_ms: 1.1,
            convert_ms: 0.4,
            encode_ms: 1.8,
            network_rtt_ms: 0.8,
            decode_ms: 1.2,
            render_ms: 0.3,
            audio_buffer_ms: 10.0,
            is_software_encoder: false,
        };
        assert!((hud.waterfall.estimated_e2e_ms() - 5.2).abs() < 0.01);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn end_to_end_live_host_client_pin_video_pli_and_relative_mouse() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "prismlink-e2e-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cfg = HostConfig {
            host_name: "Test-Host".into(),
            bind_ip: "127.0.0.1".parse().unwrap(),
            tcp_port: 0,
            udp_port: 0,
            require_pin_always: true,
            data_dir: tmp_dir.clone(),
            enable_mdns: false,
            enable_webrtc_gateway: false,
            wayland_backend: prismlink_host_core::WaylandBackendMode::Auto,
            test_pattern: true,
            issue_pin_on_start: false,
            ..HostConfig::default()
        };

        let recorder = Arc::new(RecordingInputInjector::default());
        let host = HostServer::new(
            cfg,
            PlatformOs::Linux,
            Arc::new(TestPatternPipelineFactory::new(2560, 1440, 120)),
            recorder.clone(),
        )
        .unwrap();
        let running = host.start().await.unwrap();
        let client_id = IdentityKeypair::generate();

        // Attempt 1: unpaired client -> Host replies PinRequired
        let opts_no_pin = ConnectOptions::direct_lan(
            running.tcp_addr,
            running.udp_addr.port(),
            ScenePreset::FpsEsports,
        );
        match connect_to_host(&client_id, opts_no_pin).await.unwrap() {
            ConnectOutcome::PinRequired { host_id, .. } => {
                assert_eq!(host_id, running.host_id);
            }
            ConnectOutcome::Connected(_) => panic!("expected PinRequired for unknown client"),
        }

        // Issue 6-digit PIN and connect!
        let challenge = running.issue_pin();
        let mut opts_with_pin = ConnectOptions::direct_lan(
            running.tcp_addr,
            running.udp_addr.port(),
            ScenePreset::FpsEsports,
        );
        opts_with_pin.pairing_pin = Some(challenge.pin);

        let session = match connect_to_host(&client_id, opts_with_pin).await.unwrap() {
            ConnectOutcome::Connected(s) => s,
            ConnectOutcome::PinRequired { .. } => panic!("PIN should have been accepted"),
        };

        // 1. Verify live FEC-then-Encrypt video frames arrive from dedicated OS media thread
        let frame1 = session
            .video_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        assert!(frame1.is_idr);
        assert!(frame1.payload.starts_with(&[0x00, 0x00, 0x00, 0x01]));

        // 2. Request forced PLI IDR and verify an IDR frame arrives promptly
        session.request_idr("e2e-test-pli");
        let mut saw_pli_idr = false;
        for _ in 0..20 {
            if let Ok(f) = session.video_rx.recv_timeout(Duration::from_secs(1))
                && f.frame_id > frame1.frame_id
                && f.is_idr
            {
                saw_pli_idr = true;
                break;
            }
        }
        assert!(saw_pli_idr, "expected host to honor PLI RequestIdr");

        // 3. Send relative mouse delta + discrete key press over encrypted UDP
        session.send_relative_mouse(18, -7);
        session.send_discrete(DiscreteEventKind::Key {
            hid_usage: 0x1A, // 'W'
            pressed: true,
        });
        session.send_discrete(DiscreteEventKind::MouseButton {
            button: 1,
            pressed: true,
        });

        // Wait briefly for UDP input arrival on Host
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            if !recorder.relative_moves.lock().unwrap().is_empty()
                && !recorder.keys.lock().unwrap().is_empty()
                && !recorder.buttons.lock().unwrap().is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(recorder.relative_moves.lock().unwrap()[0], (18.0, -7.0));
        assert_eq!(recorder.keys.lock().unwrap()[0], (0x1A, true));
        assert_eq!(
            recorder.buttons.lock().unwrap()[0],
            (MouseButton::Left, true)
        );

        session.disconnect();
        running.shutdown().await;
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn end_to_end_phase2_5_1_audio_gamepad_imu_haptics_and_known_hosts() {
        use prismlink_host_core::{
            AudioBackend, AudioStreamHandle, GamepadInjector, PlatformHealthItem, VirtualMicStatus,
        };
        use prismlink_media_common::{
            AudioCaptureConfig, AudioChannelLayout, AudioPcmFrame, GamepadHapticsEvent,
            GamepadKind, GamepadState, VirtualMicConfig,
        };
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        struct ToneAudioHandle(Arc<AtomicBool>);
        impl AudioStreamHandle for ToneAudioHandle {
            fn stop(self: Box<Self>) {
                self.0.store(true, Ordering::Release);
            }
        }
        struct ToneAudioBackend;
        impl AudioBackend for ToneAudioBackend {
            fn start_system_capture(
                &self,
                config: AudioCaptureConfig,
                pcm_tx: crossbeam_channel::Sender<AudioPcmFrame>,
            ) -> Result<Box<dyn AudioStreamHandle>, HostError> {
                let stop = Arc::new(AtomicBool::new(false));
                let s2 = stop.clone();
                let ch = config.layout.channels();
                std::thread::spawn(move || {
                    let mut seq = 0u32;
                    while !s2.load(Ordering::Acquire) {
                        let spc = 240usize; // 5ms at 48kHz
                        let mut samples = vec![0.0f32; spc * usize::from(ch)];
                        for i in 0..spc {
                            let val = ((seq as usize * spc + i) as f32 * 0.05).sin() * 0.3;
                            for c in 0..usize::from(ch) {
                                samples[i * usize::from(ch) + c] = val;
                            }
                        }
                        if pcm_tx
                            .send(AudioPcmFrame {
                                timestamp_48k: seq * spc as u32,
                                sample_rate_hz: 48_000,
                                channels: ch,
                                samples,
                            })
                            .is_err()
                        {
                            break;
                        }
                        seq += 1;
                        std::thread::sleep(Duration::from_millis(5));
                    }
                });
                Ok(Box::new(ToneAudioHandle(stop)))
            }
            fn start_virtual_mic(
                &self,
                _cfg: VirtualMicConfig,
                _rx: crossbeam_channel::Receiver<AudioPcmFrame>,
            ) -> Result<Box<dyn AudioStreamHandle>, HostError> {
                Err(HostError::Unsupported("phase 3".into()))
            }
            fn check_virtual_mic_readiness(&self) -> VirtualMicStatus {
                VirtualMicStatus::Ready {
                    device_name: "mock-mic".into(),
                }
            }
        }

        #[derive(Default)]
        struct RecordingGamepad {
            attached: Mutex<Vec<(u8, GamepadKind)>>,
            last_state: Mutex<Option<(u8, GamepadState)>>,
            pending_haptics: Mutex<Vec<GamepadHapticsEvent>>,
        }
        impl GamepadInjector for RecordingGamepad {
            fn is_supported(&self) -> bool {
                true
            }
            fn max_slots(&self) -> u8 {
                4
            }
            fn attach(&self, slot: u8, kind: GamepadKind) -> Result<(), HostError> {
                self.attached.lock().unwrap().push((slot, kind));
                self.pending_haptics
                    .lock()
                    .unwrap()
                    .push(GamepadHapticsEvent {
                        slot,
                        low_freq_motor: 32_000,
                        high_freq_motor: 16_000,
                        left_trigger_motor: 4_000,
                        right_trigger_motor: 8_000,
                    });
                Ok(())
            }
            fn detach(&self, _slot: u8) -> Result<(), HostError> {
                Ok(())
            }
            fn update_state(&self, slot: u8, state: &GamepadState) -> Result<(), HostError> {
                *self.last_state.lock().unwrap() = Some((slot, *state));
                Ok(())
            }
            fn poll_haptics(&self) -> Vec<GamepadHapticsEvent> {
                std::mem::take(&mut *self.pending_haptics.lock().unwrap())
            }
        }

        let tmp_dir = std::env::temp_dir().join(format!(
            "prismlink-p2-e2e-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cfg = HostConfig {
            host_name: "Phase2-TestHost".into(),
            bind_ip: std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            tcp_port: 0,
            udp_port: 0,
            require_pin_always: false,
            data_dir: tmp_dir.clone(),
            enable_mdns: false,
            enable_webrtc_gateway: false,
            wayland_backend: prismlink_host_core::WaylandBackendMode::Auto,
            test_pattern: true,
            issue_pin_on_start: false,
            ..HostConfig::default()
        };
        let gp = Arc::new(RecordingGamepad::default());
        let server = HostServer::new(
            cfg,
            PlatformOs::Linux,
            Arc::new(TestPatternPipelineFactory::new(1280, 720, 60)),
            Arc::new(RecordingInputInjector::default()),
        )
        .unwrap()
        .with_audio(Arc::new(ToneAudioBackend))
        .with_gamepad(gp.clone())
        .with_health_checks(vec![PlatformHealthItem {
            component: "uinput-uhid".into(),
            ok: true,
            detail: "ready".into(),
        }]);
        let running = server.start().await.unwrap();
        let pin = running.issue_pin().pin;

        let client_id = IdentityKeypair::generate();
        let mut opts = ConnectOptions::direct_lan(
            running.tcp_addr,
            running.udp_addr.port(),
            ScenePreset::FpsEsports,
        );
        opts.pairing_pin = Some(pin);
        opts.preferred_audio_layout = AudioChannelLayout::Surround51;

        let session = match connect_to_host(&client_id, opts).await.unwrap() {
            ConnectOutcome::Connected(s) => s,
            ConnectOutcome::PinRequired { .. } => panic!("expected accepted"),
        };
        assert_eq!(session.negotiated.health_checks.len(), 1);
        assert_eq!(
            *session.active_audio_layout.read().unwrap(),
            AudioChannelLayout::Surround51
        );

        // Install AEC3 downlink reference tap and verify real 5.1 (6-channel) Opus audio arrives!
        let tap_hits = Arc::new(AtomicUsize::new(0));
        let tap_hits2 = tap_hits.clone();
        session.set_audio_reference_tap(Some(Arc::new(move |pcm| {
            if pcm.channels == 6 && !pcm.samples.is_empty() {
                tap_hits2.fetch_add(1, Ordering::Relaxed);
            }
        })));
        let pcm = session
            .audio_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("expected 5.1 Opus audio frame over encrypted UDP");
        assert_eq!(pcm.channels, 6);
        assert!(tap_hits.load(Ordering::Relaxed) >= 1);

        // Attach DualSense gamepad -> send sticks + 6-axis IMU + buttons -> receive haptics rumble!
        session.attach_gamepad(0, GamepadKind::DualSense);
        session.send_gamepad_analog(0, 10_000, -12_000, 500, -500, 1000, 60000);
        session.send_gamepad_imu(0, [15, -25, 35], [0, 0, 981]);
        session.send_gamepad_buttons(0, 0x0000_0005);

        let hap = session
            .haptics_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("expected encrypted UDP haptics rumble feedback");
        assert_eq!(hap.slot, 0);
        assert_eq!(hap.low_freq_motor, 32_000);
        assert_eq!(hap.right_trigger_motor, 8_000);

        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            if let Some((0, st)) = *gp.last_state.lock().unwrap()
                && st.buttons == 0x5
                && st.gyro_xyz == Some([15, -25, 35])
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let (slot, st) = gp.last_state.lock().unwrap().unwrap();
        assert_eq!(slot, 0);
        assert_eq!(st.left_stick_x, 10_000);
        assert_eq!(st.buttons, 0x5);
        assert_eq!(st.gyro_xyz, Some([15, -25, 35]));

        // Verify KnownHostStore persistence round-trip
        let known_path = tmp_dir.join("known_hosts.toml");
        let mut store = KnownHostStore::default();
        store.upsert_connected(
            running.host_id,
            "Phase2-TestHost",
            "linux",
            running.tcp_addr,
            running.udp_addr.port(),
            ScenePreset::Studio444,
        );
        store.save(&known_path).unwrap();
        let reloaded = KnownHostStore::load(&known_path);
        assert_eq!(reloaded.entries().count(), 1);

        session.disconnect();
        running.shutdown().await;
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn end_to_end_phase3_lazy_clipboard_full_duplex_aec3_voice_and_asr_inject() {
        use bytes::Bytes;
        use prismlink_host_core::{
            AudioBackend, AudioStreamHandle, ClipboardBackend, ClipboardLazyFetcher,
            VirtualMicStatus,
        };
        use prismlink_media_common::{
            AudioCaptureConfig, AudioPcmFrame, ClipboardFormatMeta, ClipboardOfferMeta,
            VirtualMicConfig, sha256_bytes,
        };
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        struct RecordingVmicHandle(Arc<AtomicBool>);
        impl AudioStreamHandle for RecordingVmicHandle {
            fn stop(self: Box<Self>) {
                self.0.store(true, Ordering::Release);
            }
        }
        struct RecordingVoiceBackend {
            received_frames: Arc<AtomicUsize>,
        }
        impl AudioBackend for RecordingVoiceBackend {
            fn start_system_capture(
                &self,
                _cfg: AudioCaptureConfig,
                _tx: crossbeam_channel::Sender<AudioPcmFrame>,
            ) -> Result<Box<dyn AudioStreamHandle>, HostError> {
                Err(HostError::Unsupported("not needed for vmic test".into()))
            }
            fn start_virtual_mic(
                &self,
                _cfg: VirtualMicConfig,
                pcm_rx: crossbeam_channel::Receiver<AudioPcmFrame>,
            ) -> Result<Box<dyn AudioStreamHandle>, HostError> {
                let stop = Arc::new(AtomicBool::new(false));
                let s2 = stop.clone();
                let counter = self.received_frames.clone();
                std::thread::spawn(move || {
                    while !s2.load(Ordering::Acquire) {
                        if let Ok(frame) = pcm_rx.recv_timeout(Duration::from_millis(20))
                            && frame.channels == 1
                            && !frame.samples.is_empty()
                        {
                            counter.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                });
                Ok(Box::new(RecordingVmicHandle(stop)))
            }
            fn check_virtual_mic_readiness(&self) -> VirtualMicStatus {
                VirtualMicStatus::Ready {
                    device_name: "test-vmic".into(),
                }
            }
        }

        struct MockClipboard {
            local_tx: tokio::sync::broadcast::Sender<ClipboardOfferMeta>,
            local_bytes: Mutex<Bytes>,
            last_remote_offer: Mutex<Option<(ClipboardOfferMeta, Arc<dyn ClipboardLazyFetcher>)>>,
        }
        #[async_trait::async_trait]
        impl ClipboardBackend for MockClipboard {
            async fn advertise_remote_offer(
                &self,
                offer: ClipboardOfferMeta,
                fetcher: Arc<dyn ClipboardLazyFetcher>,
            ) -> Result<(), HostError> {
                *self.last_remote_offer.lock().unwrap() = Some((offer, fetcher));
                Ok(())
            }
            async fn read_local_mime(&self, _mime_type: &str) -> Result<Bytes, HostError> {
                Ok(self.local_bytes.lock().unwrap().clone())
            }
            fn subscribe_local_changes(
                &self,
            ) -> tokio::sync::broadcast::Receiver<ClipboardOfferMeta> {
                self.local_tx.subscribe()
            }
        }

        let tmp_dir = std::env::temp_dir().join(format!(
            "prismlink-p3-e2e-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cfg = HostConfig {
            host_name: "Phase3-TestHost".into(),
            bind_ip: std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            tcp_port: 0,
            udp_port: 0,
            require_pin_always: false,
            data_dir: tmp_dir.clone(),
            enable_mdns: false,
            enable_webrtc_gateway: false,
            wayland_backend: prismlink_host_core::WaylandBackendMode::Auto,
            test_pattern: true,
            issue_pin_on_start: false,
            ..HostConfig::default()
        };

        let (clip_tx, _) = tokio::sync::broadcast::channel(16);
        let host_payload = Bytes::from(vec![0xABu8; 96 * 1024]); // 96 KiB lazy-fetched image
        let mock_clip = Arc::new(MockClipboard {
            local_tx: clip_tx.clone(),
            local_bytes: Mutex::new(host_payload.clone()),
            last_remote_offer: Mutex::new(None),
        });
        let vmic_frames = Arc::new(AtomicUsize::new(0));
        let input_rec = Arc::new(RecordingInputInjector::default());

        let server = HostServer::new(
            cfg,
            PlatformOs::Linux,
            Arc::new(TestPatternPipelineFactory::new(640, 360, 30)),
            input_rec.clone(),
        )
        .unwrap()
        .with_audio(Arc::new(RecordingVoiceBackend {
            received_frames: vmic_frames.clone(),
        }))
        .with_clipboard(mock_clip.clone());
        let running = server.start().await.unwrap();
        let pin = running.issue_pin().pin;

        let client_id = IdentityKeypair::generate();
        let mut opts = ConnectOptions::direct_lan(
            running.tcp_addr,
            running.udp_addr.port(),
            ScenePreset::Studio444,
        );
        opts.pairing_pin = Some(pin);

        let session = match connect_to_host(&client_id, opts).await.unwrap() {
            ConnectOutcome::Connected(s) => s,
            ConnectOutcome::PinRequired { .. } => panic!("expected accepted"),
        };

        // 1. Host -> Client lazy clipboard offer + anti-loop check + 96 KiB chunked lazy fetch
        let host_hash = sha256_bytes(&host_payload);
        let _ = clip_tx.send(ClipboardOfferMeta {
            offer_id: 1,
            sha256_hash: host_hash,
            formats: vec![ClipboardFormatMeta {
                mime_type: "image/png".into(),
                byte_len: host_payload.len() as u64,
            }],
        });
        let offer = match session
            .clipboard_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("expected Host RemoteOffer on client")
        {
            ClientClipboardEvent::RemoteOffer(o) => o,
            other => panic!("expected RemoteOffer, got {other:?}"),
        };
        // Anti-loop: re-offering identical hash locally on Client MUST be suppressed!
        assert!(!session.offer_local_clipboard(host_hash, offer.formats.clone()));
        // Now Client pastes -> requests lazy fetch -> receives exact 96 KiB!
        session.request_remote_clipboard_mime(offer.offer_id, "image/png");
        let fetched = match session
            .clipboard_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("expected RemoteFetchCompleted")
        {
            ClientClipboardEvent::RemoteFetchCompleted { data, .. } => data,
            other => panic!("expected RemoteFetchCompleted, got {other:?}"),
        };
        assert_eq!(fetched, host_payload);

        // 2. Client -> Host lazy clipboard offer + Host pastes triggering lazy pull from Client!
        let client_text = Bytes::from_static("你好 PrismLink 延迟拉取剪贴板!".as_bytes());
        assert!(session.offer_local_clipboard(
            sha256_bytes(&client_text),
            vec![ClipboardFormatMeta {
                mime_type: "text/plain;charset=utf-8".into(),
                byte_len: client_text.len() as u64,
            }],
        ));
        let deadline = Instant::now() + Duration::from_secs(2);
        while mock_clip.last_remote_offer.lock().unwrap().is_none() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let (remote_offer, fetcher) = mock_clip
            .last_remote_offer
            .lock()
            .unwrap()
            .clone()
            .expect("Host should receive client clipboard offer");
        let fetch_task = tokio::spawn(async move {
            fetcher
                .fetch_mime(remote_offer.offer_id, "text/plain;charset=utf-8")
                .await
        });
        match session
            .clipboard_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("client should receive RemoteFetchRequest")
        {
            ClientClipboardEvent::RemoteFetchRequest {
                offer_id,
                mime_type,
                ..
            } => {
                session.send_local_clipboard_data(offer_id, mime_type, client_text.clone());
            }
            other => panic!("expected RemoteFetchRequest, got {other:?}"),
        }
        let host_got = fetch_task.await.unwrap().unwrap();
        assert_eq!(host_got, client_text);

        // 3. Full-duplex AEC3 + Opus 10ms Voice Uplink reaching Host Virtual Mic!
        let mic_tone: Vec<f32> = (0..480 * 6)
            .map(|i| (i as f32 * 0.08).sin() * 0.35)
            .collect();
        session.push_mic_pcm_48k_mono(&mic_tone);
        let v_deadline = Instant::now() + Duration::from_secs(2);
        while vmic_frames.load(Ordering::Relaxed) < 3 && Instant::now() < v_deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            vmic_frames.load(Ordering::Relaxed) >= 3,
            "expected >= 3 decoded voice frames in Host virtual mic, got {}",
            vmic_frames.load(Ordering::Relaxed)
        );

        // 4. Driverless ASR UTF-8 text injection reaching Host InputInjector!
        session.send_asr_text("语音打字测试 Rocket 🚀", true);
        let a_deadline = Instant::now() + Duration::from_secs(2);
        while input_rec.utf8_texts.lock().unwrap().is_empty() && Instant::now() < a_deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            input_rec.utf8_texts.lock().unwrap()[0],
            "语音打字测试 Rocket 🚀"
        );

        session.disconnect();
        running.shutdown().await;
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn end_to_end_phase7_bidirectional_file_transfer_camera_uplink_special_keys_and_power_dry_run()
     {
        use prismlink_host_core::{
            PersistedHostSettings, VirtualCameraBackend, VirtualCameraStatus,
        };
        use prismlink_media_common::{
            CameraFrameI420, generate_synthetic_camera_i420, sha256_file,
        };
        use prismlink_protocol::proto::{RemotePowerAction, SpecialKeyAction};
        use std::sync::atomic::{AtomicU64, Ordering};

        struct RecordingVirtualCamera {
            frames: AtomicU64,
        }
        impl VirtualCameraBackend for RecordingVirtualCamera {
            fn is_supported(&self) -> bool {
                true
            }
            fn status(&self) -> VirtualCameraStatus {
                VirtualCameraStatus::Ready {
                    device_name: "Test-Virtual-Cam".into(),
                }
            }
            fn start(&self, _w: u32, _h: u32, _fps: u32) -> Result<(), HostError> {
                Ok(())
            }
            fn push_frame_i420(&self, _frame: &CameraFrameI420) -> Result<(), HostError> {
                self.frames.fetch_add(1, Ordering::Relaxed);
                Ok(())
            }
            fn stop(&self) {}
            fn frames_pushed(&self) -> u64 {
                self.frames.load(Ordering::Relaxed)
            }
        }

        let tmp_dir = std::env::temp_dir().join(format!(
            "prismlink-p7-e2e-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let host_files_dir = tmp_dir.join("host_recv");
        let client_files_dir = tmp_dir.join("client_recv");
        std::fs::create_dir_all(&host_files_dir).unwrap();
        std::fs::create_dir_all(&client_files_dir).unwrap();

        let settings_path = tmp_dir.join("host.toml");
        let hsettings = PersistedHostSettings {
            file_save_dir: host_files_dir.to_string_lossy().into_owned(),
            ..PersistedHostSettings::default()
        };
        hsettings.save_atomic(&settings_path).unwrap();

        let cfg = HostConfig {
            host_name: "Phase7-Host".into(),
            bind_ip: "127.0.0.1".parse().unwrap(),
            tcp_port: 0,
            udp_port: 0,
            require_pin_always: false,
            data_dir: tmp_dir.clone(),
            enable_mdns: false,
            enable_webrtc_gateway: false,
            enable_admin_http: false,
            enable_tray: false,
            settings_path: Some(settings_path),
            wayland_backend: prismlink_host_core::WaylandBackendMode::Auto,
            test_pattern: true,
            issue_pin_on_start: false,
            ..HostConfig::default()
        };

        let recorder = Arc::new(RecordingInputInjector::default());
        let vcam = Arc::new(RecordingVirtualCamera {
            frames: AtomicU64::new(0),
        });
        let host = HostServer::new(
            cfg,
            PlatformOs::Linux,
            Arc::new(TestPatternPipelineFactory::new(1280, 720, 60)),
            recorder.clone(),
        )
        .unwrap()
        .with_virtual_camera(vcam.clone());
        let running = host.start().await.unwrap();
        let challenge = running.issue_pin();

        let client_id = IdentityKeypair::generate();
        let mut opts = ConnectOptions::direct_lan(
            running.tcp_addr,
            running.udp_addr.port(),
            ScenePreset::FpsEsports,
        );
        opts.pairing_pin = Some(challenge.pin);
        opts.file_save_dir = client_files_dir.clone();

        let session = match connect_to_host(&client_id, opts).await.unwrap() {
            ConnectOutcome::Connected(s) => s,
            ConnectOutcome::PinRequired { .. } => panic!("PIN should have succeeded"),
        };

        // 1. Client -> Host rate-limited file upload (> 64KB across multiple 24KB chunks) + SHA-256 verification
        let src_upload = tmp_dir.join("client_to_host.bin");
        let upload_bytes: Vec<u8> = (0..100_000u32)
            .map(|i| (i.wrapping_mul(31) & 0xFF) as u8)
            .collect();
        std::fs::write(&src_upload, &upload_bytes).unwrap();
        let expected_up_sha = sha256_file(&src_upload).unwrap();

        let _tid = session.send_file(src_upload, 50);
        let up_deadline = Instant::now() + Duration::from_secs(5);
        let mut upload_completed = false;
        while Instant::now() < up_deadline {
            if let Ok(ev) = session
                .file_event_rx
                .recv_timeout(Duration::from_millis(50))
                && let ClientFileTransferEvent::Completed {
                    direction,
                    saved_path,
                    ..
                } = ev
                && direction == "upload"
            {
                assert_eq!(
                    sha256_file(std::path::Path::new(&saved_path)).unwrap(),
                    expected_up_sha
                );
                upload_completed = true;
                break;
            }
        }
        assert!(
            upload_completed,
            "Client -> Host file transfer must complete with matching SHA-256"
        );

        // 2. Host -> Client bidirectional file push via Admin API + SHA-256 verification
        let src_download = tmp_dir.join("host_to_client.bin");
        let download_bytes: Vec<u8> = (0..80_000u32)
            .map(|i| (i.wrapping_mul(17) & 0xFF) as u8)
            .collect();
        std::fs::write(&src_download, &download_bytes).unwrap();
        let expected_down_sha = sha256_file(&src_download).unwrap();
        running
            .admin_handle()
            .send_file_to_active_session(src_download, None)
            .unwrap();
        let down_deadline = Instant::now() + Duration::from_secs(5);
        let mut download_completed = false;
        while Instant::now() < down_deadline {
            if let Ok(ev) = session
                .file_event_rx
                .recv_timeout(Duration::from_millis(50))
                && let ClientFileTransferEvent::Completed {
                    direction,
                    saved_path,
                    ..
                } = ev
                && direction == "download"
            {
                assert_eq!(
                    sha256_file(std::path::Path::new(&saved_path)).unwrap(),
                    expected_down_sha
                );
                download_completed = true;
                break;
            }
        }
        assert!(
            download_completed,
            "Host -> Client file transfer must complete with matching SHA-256"
        );

        // 3. Camera Uplink over encrypted UDP ChannelId::CameraUplink -> Host VirtualCameraBackend
        session.set_camera_uplink(true, 160, 120, 30);
        tokio::time::sleep(Duration::from_millis(50)).await;
        for i in 0..3u32 {
            let f = generate_synthetic_camera_i420(160, 120, i, u64::from(i) * 33_333);
            session.send_camera_i420_frame(&f);
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let cam_deadline = Instant::now() + Duration::from_secs(2);
        while vcam.frames_pushed() < 2 && Instant::now() < cam_deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            vcam.frames_pushed() >= 2,
            "expected >= 2 camera frames received by Host VirtualCameraBackend, got {}",
            vcam.frames_pushed()
        );

        // 4. SpecialKey (Ctrl+Alt+Del) + RemotePower (dry_run = true)
        session.send_special_key(SpecialKeyAction::CtrlAltDel);
        session.send_remote_power(RemotePowerAction::Shutdown, true);
        let power_res = session
            .power_result_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("expected RemotePowerResult for dry_run");
        assert!(power_res.accepted);
        assert!(power_res.detail.contains("dry_run"));
        {
            let keys = recorder.keys.lock().unwrap();
            assert!(keys.contains(&(0xE0, true)) && keys.contains(&(0x4C, true)));
        }

        session.disconnect();
        running.shutdown().await;
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
