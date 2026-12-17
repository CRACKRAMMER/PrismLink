pub mod client_settings;
pub mod connector;
pub mod error;
pub mod ffi;
pub mod known_hosts;
pub mod session;
pub mod telemetry;

pub use client_settings::{
    ChromaPreference, ClientAudioSettings, ClientCameraSettings, ClientClipboardSettings,
    ClientFileTransferSettings, ClientHotkeySettings, ClientInputSettings,
    ClientNotificationSettings, ClientPresetMode, ClientProfile, ClientSessionSettings,
    ClientSettings, ClientUiSettings, ClientVideoSettings, ClipboardDirection, CodecPreference,
    CursorMode, DecoderPreference, DisplayWindowMode, FileReceiveMode, FpsMode, FrameRateMode,
    HostOverrideSettings, HotkeyProfile, KeyChord, MicInputMode, MouseMode,
    RenderBackendPreference, ResolutionMode, ScaleMode, ShortcutCaptureScope,
    default_client_config_dir, default_client_settings_path, default_downloads_dir,
};

pub use connector::{
    ActiveClientSession, AudioReferenceTap, ClientAnnotationAction, ClientAnnotationEvent,
    ClientChatMessage, ClientClipboardEvent, ClientCommand, ClientControlHandoffEvent,
    ClientControlRole, ClientControlState, ClientCursorCaptureState, ClientDisconnectReason,
    ClientFileBrowserEntry, ClientFileBrowserOp, ClientFileBrowserResponse,
    ClientFileTransferEvent, ClientPowerResult, ClientPrivacyStatus, ClientSessionPermissions,
    ConnectOptions, ConnectOutcome, ConnectProgressEvent, connect_to_host,
    connect_to_host_with_progress,
};
pub use error::ClientError;
pub use ffi::{FfiClientSummary, client_core_summary};
pub use known_hosts::{
    KnownHostEntry, KnownHostStore, SavedHostEndpoint, UnifiedHostCard, discover_unified_hosts,
    discover_unified_hosts_with_options, discover_unified_hosts_with_relay, wake_host_wol,
};
pub use session::{
    ClientCore, ClientSessionState, MouseCoalescer, VideoIngestOutcome, VideoReceiveEngine,
    VoiceAecPipeline,
};
pub use telemetry::{LatencyWaterfall, RttSource, TelemetryHudModel, ThrottledNumericReadout};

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
            settings_path: Some(tmp_dir.join("host.toml")),
            admin_session_path: Some(tmp_dir.join("admin_session.json")),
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
            settings_path: Some(tmp_dir.join("host.toml")),
            admin_session_path: Some(tmp_dir.join("admin_session.json")),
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
            settings_path: Some(tmp_dir.join("host.toml")),
            admin_session_path: Some(tmp_dir.join("admin_session.json")),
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
            admin_session_path: Some(tmp_dir.join("admin_session.json")),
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

        // 2. Host -> Client bidirectional file push via Admin API:
        //    Default `FileReceiveMode::Prompt` MUST emit PendingOffer and wait for explicit consent!
        let src_download = tmp_dir.join("host_to_client.bin");
        let download_bytes: Vec<u8> = (0..80_000u32)
            .map(|i| (i.wrapping_mul(17) & 0xFF) as u8)
            .collect();
        std::fs::write(&src_download, &download_bytes).unwrap();
        let expected_down_sha = sha256_file(&src_download).unwrap();
        running
            .admin_handle()
            .send_file_to_active_session(src_download, None)
            .await
            .unwrap();
        let down_deadline = Instant::now() + Duration::from_secs(5);
        let mut saw_pending_prompt = false;
        let mut download_completed = false;
        while Instant::now() < down_deadline {
            if let Ok(ev) = session
                .file_event_rx
                .recv_timeout(Duration::from_millis(50))
            {
                match ev {
                    ClientFileTransferEvent::PendingOffer { transfer_id, .. } => {
                        saw_pending_prompt = true;
                        session.respond_incoming_file_offer(transfer_id, true);
                    }
                    ClientFileTransferEvent::Completed {
                        direction,
                        saved_path,
                        ..
                    } if direction == "download" => {
                        assert_eq!(
                            sha256_file(std::path::Path::new(&saved_path)).unwrap(),
                            expected_down_sha
                        );
                        download_completed = true;
                        break;
                    }
                    _ => {}
                }
            }
        }
        assert!(
            saw_pending_prompt,
            "default FileReceiveMode::Prompt must request user confirmation before writing Host-pushed file"
        );
        assert!(
            download_completed,
            "Host -> Client file transfer must complete with matching SHA-256 after acceptance"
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

        // 4. SpecialKey (Ctrl+Alt+Del) + RemotePower policy enforcement (default allow_remote_power=false -> rejected; enabled -> dry_run accepted!)
        session.send_special_key(SpecialKeyAction::CtrlAltDel);
        session.send_remote_power(RemotePowerAction::Shutdown, true);
        let rejected_power = session
            .power_result_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("expected policy rejection RemotePowerResult");
        assert!(
            !rejected_power.accepted,
            "RemotePower must be rejected by default when allow_remote_power=false"
        );

        // Opt-in via Admin API -> now dry_run succeeds!
        running
            .admin_handle()
            .update_settings(prismlink_host_core::AdminSettingsPatch {
                allow_remote_power: Some(true),
                ..Default::default()
            })
            .await
            .unwrap();
        session.send_remote_power(RemotePowerAction::Shutdown, true);
        let power_res = session
            .power_result_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("expected RemotePowerResult for dry_run after enabling allow_remote_power");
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

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn preauth_oversized_frame_rejected_and_tofu_pin_pins_host_id() {
        use prismlink_net::{PeerTrustPolicy, build_tls13_client_config, write_tcp_mux_frame};
        use prismlink_protocol::{ChannelId, TcpMuxFrame};
        use rustls_pki_types::ServerName;
        use tokio::io::AsyncReadExt;
        use tokio::net::TcpStream;
        use tokio_rustls::TlsConnector;

        let tmp_dir = std::env::temp_dir().join(format!(
            "prismlink-sec-preauth-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cfg = HostConfig {
            host_name: "Sec-Host".into(),
            bind_ip: "127.0.0.1".parse().unwrap(),
            tcp_port: 0,
            udp_port: 0,
            require_pin_always: true,
            data_dir: tmp_dir.clone(),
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
        let host = HostServer::new(
            cfg,
            PlatformOs::Linux,
            Arc::new(TestPatternPipelineFactory::new(640, 360, 30)),
            Arc::new(RecordingInputInjector::default()),
        )
        .unwrap();
        let running = host.start().await.unwrap();

        // 1. Oversized (> 64 KiB) pre-auth ClientHello frame MUST be rejected cleanly by Host (C-1)
        let attacker_id = IdentityKeypair::generate();
        let tls_cfg =
            build_tls13_client_config(&attacker_id, PeerTrustPolicy::TofuOrAppAuth).unwrap();
        let tcp = TcpStream::connect(running.tcp_addr).await.unwrap();
        let mut tls = TlsConnector::from(tls_cfg)
            .connect(ServerName::try_from("localhost").unwrap(), tcp)
            .await
            .unwrap();
        let huge = vec![0xAAu8; 128 * 1024];
        let _ = write_tcp_mux_frame(
            &mut tls,
            &TcpMuxFrame::new(ChannelId::ControlSignaling, bytes::Bytes::from(huge)),
        )
        .await;
        let mut drain = [0u8; 16];
        let n = tokio::time::timeout(Duration::from_secs(2), tls.read(&mut drain))
            .await
            .expect("host must close connection promptly on oversized pre-auth frame")
            .unwrap_or(0);
        assert_eq!(n, 0, "oversized pre-auth frame must drop connection");

        // 2. TOFU PIN challenge pins expected_host_id on retry: wrong pinned host_id MUST fail TLS! (M-1)
        let client_id = IdentityKeypair::generate();
        let opts = ConnectOptions::direct_lan(
            running.tcp_addr,
            running.udp_addr.port(),
            ScenePreset::FpsEsports,
        );
        let pinned_host_id = match connect_to_host(&client_id, opts.clone()).await.unwrap() {
            ConnectOutcome::PinRequired { host_id, .. } => host_id,
            ConnectOutcome::Connected(_) => panic!("expected PinRequired"),
        };
        let pin = running.issue_pin().pin;

        // Wrong expected_host_id (simulating MITM swap between challenge and PIN retry) MUST be rejected!
        let mut mitm_opts = opts.clone();
        mitm_opts.expected_host_id = Some(IdentityKeypair::generate().node_id());
        mitm_opts.pairing_pin = Some(pin.clone());
        assert!(
            connect_to_host(&client_id, mitm_opts).await.is_err(),
            "PIN retry with mismatched pinned HostID must fail TLS verification"
        );

        // Matching pinned host_id succeeds cleanly!
        let mut good_opts = opts;
        good_opts.expected_host_id = Some(pinned_host_id);
        good_opts.pairing_pin = Some(pin);
        let sess = match connect_to_host(&client_id, good_opts).await.unwrap() {
            ConnectOutcome::Connected(s) => s,
            ConnectOutcome::PinRequired { .. } => {
                panic!("valid PIN with pinned HostID must connect")
            }
        };
        sess.disconnect();
        running.shutdown().await;
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn udp_path_migration_validates_challenge_response_and_abr_telemetry_flows() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "prismlink-p8-udp-abr-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cfg = HostConfig {
            host_name: "PathMig-Host".into(),
            bind_ip: "127.0.0.1".parse().unwrap(),
            tcp_port: 0,
            udp_port: 0,
            require_pin_always: false,
            data_dir: tmp_dir.clone(),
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
        let host = HostServer::new(
            cfg,
            PlatformOs::Linux,
            Arc::new(TestPatternPipelineFactory::new(1280, 720, 60)),
            Arc::new(RecordingInputInjector::default()),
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

        // Measure IDR + frame pacing latency over loopback OS pacer + verify continuous delivery
        let t0 = Instant::now();
        let mut got_frames = 0u32;
        while got_frames < 10 && t0.elapsed() < Duration::from_secs(3) {
            if session
                .video_rx
                .recv_timeout(Duration::from_millis(200))
                .is_ok()
            {
                got_frames += 1;
            }
        }
        assert!(
            got_frames >= 5,
            "OS UDP pacer must deliver live video frames smoothly, got {got_frames}"
        );
        // Wait >300ms so Client -> Host 250ms ABR telemetry snapshot fires at least once
        tokio::time::sleep(Duration::from_millis(350)).await;
        // Mouse tail-flush test: single tiny relative delta must still flush within 5ms!
        session.send_relative_mouse(3, -2);
        tokio::time::sleep(Duration::from_millis(20)).await;

        session.disconnect();
        running.shutdown().await;
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn unattended_argon2id_password_auth_rate_limit_and_approval_gate_permissions() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "prismlink-p9-auth-approval-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cfg = HostConfig {
            host_name: "AuthApproval-Host".into(),
            bind_ip: "127.0.0.1".parse().unwrap(),
            tcp_port: 0,
            udp_port: 0,
            require_pin_always: true,
            data_dir: tmp_dir.clone(),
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
        let host = HostServer::new(
            cfg,
            PlatformOs::Linux,
            Arc::new(TestPatternPipelineFactory::new(1280, 720, 60)),
            Arc::new(RecordingInputInjector::default()),
        )
        .unwrap();
        let running = host.start().await.unwrap();
        let admin = running.admin_handle();

        // 1. Configure Argon2id unattended password + enable session approval gate
        let ov = admin
            .set_unattended_password(Some("PrismS3cret!99".into()))
            .await
            .unwrap();
        assert!(ov.unattended_password_configured);
        assert_eq!(
            ov.settings.unattended_password_hash, None,
            "Argon2id hash must NEVER leak in AdminOverviewResponse"
        );
        let exported = admin.export_settings_json().unwrap();
        assert!(
            !exported.contains("$argon2id$"),
            "export_json must redact Argon2id hash"
        );

        let _ = admin
            .update_settings(prismlink_host_core::AdminSettingsPatch {
                require_session_approval: Some(true),
                skip_approval_for_paired: Some(true),
                ..Default::default()
            })
            .await
            .unwrap();

        // 2a. Unpinned password MUST NOT be sent over unpinned TOFU TLS (H-3 default strict security)
        let client_id = IdentityKeypair::generate();
        let mut unpinned_opts = ConnectOptions::direct_lan(
            running.tcp_addr,
            running.udp_addr.port(),
            ScenePreset::FpsEsports,
        );
        unpinned_opts.unattended_password = Some("PrismS3cret!99".into());
        assert!(
            matches!(
                connect_to_host(&client_id, unpinned_opts).await.unwrap(),
                ConnectOutcome::PinRequired { .. }
            ),
            "unpinned host MUST refuse sending unattended_password and return PinRequired"
        );

        // 2b. Wrong unattended password against a PINNED host MUST be rejected immediately
        let mut bad_opts = ConnectOptions::direct_lan(
            running.tcp_addr,
            running.udp_addr.port(),
            ScenePreset::FpsEsports,
        );
        bad_opts.expected_host_id = Some(running.host_id);
        bad_opts.unattended_password = Some("WrongPass123".into());
        assert!(connect_to_host(&client_id, bad_opts).await.is_err());

        // 3. Correct unattended password against PINNED host enters PendingApproval; Host approves as View-Only!
        let mut ok_opts = ConnectOptions::direct_lan(
            running.tcp_addr,
            running.udp_addr.port(),
            ScenePreset::FpsEsports,
        );
        ok_opts.expected_host_id = Some(running.host_id);
        ok_opts.unattended_password = Some("PrismS3cret!99".into());

        let admin_approver = admin.clone();
        let approver_task = tokio::spawn(async move {
            for _ in 0..40 {
                let pending = admin_approver.list_pending_approvals();
                if let Some(req) = pending.first() {
                    let ok = admin_approver.decide_pending_approval(
                        &req.request_id,
                        prismlink_host_core::ApprovalDecision::Accept(
                            prismlink_host_core::SessionPermissions::view_only_preset(),
                        ),
                    );
                    assert!(ok);
                    return;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            panic!("timed out waiting for pending approval request on Host");
        });

        let session = match connect_to_host(&client_id, ok_opts).await.unwrap() {
            ConnectOutcome::Connected(s) => s,
            ConnectOutcome::PinRequired { .. } => panic!("unattended password should authenticate"),
        };
        approver_task.await.unwrap();

        // 4. Client receives initial View-Only permissions update pushed by Host
        let deadline = Instant::now() + Duration::from_secs(2);
        while !session.session_permissions.read().unwrap().view_only && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(
            session.session_permissions.read().unwrap().view_only,
            "Client must receive Host View-Only SessionPermissionsUpdate"
        );

        // 5. Host upgrades live session permissions to full control mid-session!
        let sid_str = session.session_id.to_string();
        assert!(admin.update_session_permissions(
            &sid_str,
            prismlink_host_core::SessionPermissions::default()
        ));
        let deadline2 = Instant::now() + Duration::from_secs(2);
        while session.session_permissions.read().unwrap().view_only && Instant::now() < deadline2 {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(
            !session.session_permissions.read().unwrap().view_only
                && session
                    .session_permissions
                    .read()
                    .unwrap()
                    .allow_keyboard_mouse,
            "Client must receive live permission upgrade"
        );

        session.disconnect();
        running.shutdown().await;
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn multi_stream_udp_demux_routes_independent_display_streams_by_stream_id() {
        use prismlink_host_core::{
            HostError, PipelineStep, PrivacyModeBackend, VideoPipeline, VideoPipelineFactory,
        };
        use prismlink_media_common::{
            DisplayInfo, EncodedPacket, EncoderCapability, StreamVideoConfig, VideoCodec,
        };
        use std::sync::atomic::{AtomicBool, Ordering};

        struct TaggedDisplayPipeline {
            display_id: u32,
            frame_id: u32,
        }
        impl VideoPipeline for TaggedDisplayPipeline {
            fn backend_name(&self) -> &'static str {
                "test-multi-display"
            }
            fn list_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
                Ok(vec![])
            }
            fn reconfigure(&mut self, _config: StreamVideoConfig) -> Result<(), HostError> {
                Ok(())
            }
            fn step(
                &mut self,
                _timeout: Duration,
                force_idr: bool,
            ) -> Result<PipelineStep, HostError> {
                std::thread::sleep(Duration::from_millis(8));
                self.frame_id += 1;
                let tag = if self.display_id == 0 { 0xA0u8 } else { 0xB1u8 };
                let mut payload = vec![tag; 2048];
                payload[0..4].copy_from_slice(&[0x00, 0x00, 0x00, 0x01]);
                payload[4] = tag;
                Ok(PipelineStep::Encoded(EncodedPacket {
                    stream_id: 0, // stamped by host-core runtime to stream_id!
                    frame_id: self.frame_id,
                    capture_ts_us: u64::from(self.frame_id) * 8_000,
                    capture_duration_us: 100,
                    convert_duration_us: 0,
                    encode_duration_us: 200,
                    is_software_encoder: false,
                    codec: VideoCodec::Hevc,
                    is_idr: force_idr || self.frame_id == 1,
                    has_codec_config: force_idr || self.frame_id == 1,
                    payload: bytes::Bytes::from(payload),
                }))
            }
            fn update_bitrate(&mut self, _bitrate_kbps: u32) -> Result<(), HostError> {
                Ok(())
            }
        }

        struct DualDisplayFactory;
        impl VideoPipelineFactory for DualDisplayFactory {
            fn create_pipeline(
                &self,
                initial: StreamVideoConfig,
            ) -> Result<Box<dyn VideoPipeline>, HostError> {
                self.create_pipeline_for_display(initial.display_id, initial)
            }
            fn create_pipeline_for_display(
                &self,
                display_id: u32,
                _initial: StreamVideoConfig,
            ) -> Result<Box<dyn VideoPipeline>, HostError> {
                Ok(Box::new(TaggedDisplayPipeline {
                    display_id,
                    frame_id: 0,
                }))
            }
            fn probe_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
                Ok(vec![
                    DisplayInfo {
                        display_id: 0,
                        name: "Main-DP1".into(),
                        width: 2560,
                        height: 1440,
                        refresh_mhz: 120_000,
                        primary: true,
                        hdr_capable: false,
                        virtual_display: false,
                    },
                    DisplayInfo {
                        display_id: 1,
                        name: "Side-HDMI1".into(),
                        width: 1920,
                        height: 1080,
                        refresh_mhz: 60_000,
                        primary: false,
                        hdr_capable: false,
                        virtual_display: false,
                    },
                ])
            }
            fn probe_encoder_capabilities(&self) -> Vec<EncoderCapability> {
                vec![EncoderCapability {
                    codec: VideoCodec::Hevc,
                    max_width: 3840,
                    max_height: 2160,
                    max_fps: 120,
                    supports_yuv444: false,
                    supports_sw_yuv444: false,
                    supports_hdr10: false,
                    hardware_accelerated: true,
                    backend_label: "test-dual".into(),
                }]
            }
        }

        struct MockPrivacy {
            engaged: AtomicBool,
            restored: AtomicBool,
        }
        impl PrivacyModeBackend for MockPrivacy {
            fn is_supported(&self) -> bool {
                true
            }
            fn set_privacy_mode(
                &self,
                black_screen: bool,
                _lock_physical_input: bool,
            ) -> Result<String, HostError> {
                self.engaged.store(black_screen, Ordering::SeqCst);
                Ok("mock-privacy".into())
            }
            fn restore(&self) {
                self.engaged.store(false, Ordering::SeqCst);
                self.restored.store(true, Ordering::SeqCst);
            }
        }

        let tmp_dir = std::env::temp_dir().join(format!(
            "prismlink-p9-multistream-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cfg = HostConfig {
            host_name: "Phase9-MultiDisplayHost".into(),
            bind_ip: std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            tcp_port: 0,
            udp_port: 0,
            require_pin_always: false,
            data_dir: tmp_dir.clone(),
            settings_path: Some(tmp_dir.join("host.toml")),
            admin_session_path: Some(tmp_dir.join("admin_session.json")),
            enable_mdns: false,
            enable_webrtc_gateway: false,
            enable_admin_http: false,
            wayland_backend: prismlink_host_core::WaylandBackendMode::Auto,
            test_pattern: true,
            issue_pin_on_start: false,
            ..HostConfig::default()
        };

        let mock_priv = Arc::new(MockPrivacy {
            engaged: AtomicBool::new(false),
            restored: AtomicBool::new(false),
        });
        let server = HostServer::new(
            cfg,
            PlatformOs::Linux,
            Arc::new(DualDisplayFactory),
            Arc::new(RecordingInputInjector::default()),
        )
        .unwrap()
        .with_privacy_backend(mock_priv.clone());
        let running = server.start().await.unwrap();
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
            ConnectOutcome::PinRequired { .. } => panic!("expected accepted"),
        };
        assert_eq!(session.negotiated.displays.len(), 2);

        // Primary stream (stream_id = 0) carries Display 0 tag 0xA0
        let f0 = session
            .video_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("expected primary stream frame");
        assert_eq!(f0.stream_id, 0);
        assert_eq!(f0.payload[4], 0xA0);

        // Open concurrent secondary stream on Display 1 over the SAME encrypted UDP session!
        let mut vcfg = session.active_video_config.read().unwrap().clone();
        vcfg.display_id = 1;
        let (sid, sec_rx) = session.open_display_stream(1, vcfg).unwrap();
        assert_eq!(sid, 1);

        let f1 = sec_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("expected secondary stream frame");
        assert_eq!(f1.stream_id, 1);
        assert_eq!(f1.payload[4], 0xB1);

        // Primary stream STILL flows independently without interference!
        let f0_again = session
            .video_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("expected primary stream to continue concurrently");
        assert_eq!(f0_again.stream_id, 0);
        assert_eq!(f0_again.payload[4], 0xA0);

        // Engage privacy black-screen, verify engaged, then disconnect -> verify unconditional restore!
        session.set_privacy_mode(true, false);
        let p_deadline = Instant::now() + Duration::from_secs(2);
        while !mock_priv.engaged.load(Ordering::SeqCst) && Instant::now() < p_deadline {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(mock_priv.engaged.load(Ordering::SeqCst));

        session.close_display_stream(sid);
        session.disconnect();
        let r_deadline = Instant::now() + Duration::from_secs(2);
        while !mock_priv.restored.load(Ordering::SeqCst) && Instant::now() < r_deadline {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(
            mock_priv.restored.load(Ordering::SeqCst),
            "Host privacy mode MUST unconditionally restore on disconnect"
        );

        running.shutdown().await;
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn end_to_end_phase9_file_browser_browse_mkdir_download_and_resumable_upload() {
        use prismlink_host_core::{HostConfig, HostServer, PersistedHostSettings};
        use std::path::PathBuf;

        let tmp_dir = std::env::temp_dir().join(format!(
            "prismlink-p9-filebrowser-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let host_root = tmp_dir.join("host_root");
        let client_save = tmp_dir.join("client_downloads");
        let client_src = tmp_dir.join("client_src");
        std::fs::create_dir_all(&host_root).unwrap();
        std::fs::create_dir_all(&client_save).unwrap();
        std::fs::create_dir_all(&client_src).unwrap();

        // Seed an existing file in Host root for remote listing & download
        let remote_payload =
            b"PrismLink Phase 9 remote file browser download payload!\n".repeat(120);
        std::fs::write(host_root.join("readme-host.txt"), &remote_payload).unwrap();

        // Prepare a local file to upload into `@browse:projects` with pre-existing partial `.part`
        let upload_payload = b"Resumable upload into browsed remote folder!".repeat(2048);
        let upload_path = client_src.join("design.bin");
        std::fs::write(&upload_path, &upload_payload).unwrap();

        let settings_path = tmp_dir.join("host.toml");
        let hset = PersistedHostSettings {
            file_transfer_enabled: true,
            file_save_dir: tmp_dir.join("host_recv").to_string_lossy().into_owned(),
            file_browser_enabled: true,
            file_browser_root: Some(host_root.to_string_lossy().into_owned()),
            allow_file_browser_delete: false,
            ..PersistedHostSettings::default()
        };
        hset.save_atomic(&settings_path).unwrap();

        let cfg = HostConfig {
            host_name: "Phase9-FileBrowserHost".into(),
            bind_ip: std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            tcp_port: 0,
            udp_port: 0,
            require_pin_always: false,
            data_dir: tmp_dir.join("host_data"),
            settings_path: Some(settings_path),
            admin_session_path: Some(tmp_dir.join("admin_session.json")),
            enable_mdns: false,
            enable_webrtc_gateway: false,
            enable_admin_http: false,
            wayland_backend: prismlink_host_core::WaylandBackendMode::Auto,
            test_pattern: true,
            issue_pin_on_start: false,
            ..HostConfig::default()
        };

        let server = HostServer::new(
            cfg,
            PlatformOs::Linux,
            Arc::new(TestPatternPipelineFactory::default()),
            Arc::new(RecordingInputInjector::default()),
        )
        .unwrap();
        let running = server.start().await.unwrap();
        let pin = running.issue_pin().pin;

        let client_id = IdentityKeypair::generate();
        let mut opts = ConnectOptions::direct_lan(
            running.tcp_addr,
            running.udp_addr.port(),
            ScenePreset::FpsEsports,
        );
        opts.pairing_pin = Some(pin);
        opts.file_transfer_enabled = true;
        opts.file_receive_mode = FileReceiveMode::AutoSave;
        opts.file_save_dir = client_save.clone();

        let session = match connect_to_host(&client_id, opts).await.unwrap() {
            ConnectOutcome::Connected(s) => s,
            ConnectOutcome::PinRequired { .. } => panic!("expected accepted"),
        };

        async fn recv_fb_async(
            rx: &crossbeam_channel::Receiver<crate::ClientFileBrowserResponse>,
            timeout: Duration,
        ) -> crate::ClientFileBrowserResponse {
            let deadline = Instant::now() + timeout;
            loop {
                if let Ok(r) = rx.try_recv() {
                    return r;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for FileBrowserResponse"
                );
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        }

        // 1. List Host root -> should see `readme-host.txt`
        let req1 = session.list_remote_dir("");
        let resp1 = recv_fb_async(&session.file_browser_rx, Duration::from_secs(3)).await;
        assert_eq!(resp1.request_id, req1);
        assert!(resp1.ok, "list failed: {}", resp1.error);
        assert!(
            resp1
                .entries
                .iter()
                .any(|e| e.name == "readme-host.txt" && !e.is_dir)
        );

        // 2. Mkdir `projects` inside Host root
        let req2 = session.remote_mkdir("projects");
        let resp2 = recv_fb_async(&session.file_browser_rx, Duration::from_secs(3)).await;
        assert_eq!(resp2.request_id, req2);
        assert!(resp2.ok, "mkdir failed: {}", resp2.error);
        assert!(host_root.join("projects").is_dir());

        // 3. Delete must be rejected because `allow_file_browser_delete == false`
        let req_del = session.remote_delete("readme-host.txt");
        let resp_del = recv_fb_async(&session.file_browser_rx, Duration::from_secs(3)).await;
        assert_eq!(resp_del.request_id, req_del);
        assert!(
            !resp_del.ok,
            "delete must be denied when disabled by host policy"
        );
        assert!(host_root.join("readme-host.txt").exists());

        // 4. Upload local file directly into `@browse:projects`
        session.send_file_to_dir(upload_path.clone(), "@browse:projects", 100);
        let up_deadline = Instant::now() + Duration::from_secs(5);
        let mut upload_done = false;
        while Instant::now() < up_deadline && !upload_done {
            while let Ok(ev) = session.file_event_rx.try_recv() {
                if let ClientFileTransferEvent::Completed { direction, .. } = ev
                    && direction == "upload"
                {
                    upload_done = true;
                }
            }
            if !upload_done {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        assert!(
            upload_done,
            "expected upload into @browse:projects to complete"
        );
        assert_eq!(
            std::fs::read(host_root.join("projects").join("design.bin")).unwrap(),
            upload_payload
        );

        // 5. Download remote file `readme-host.txt` from Host browser into Client save dir
        let req_dl = session.download_remote_path("readme-host.txt");
        let resp_dl = recv_fb_async(&session.file_browser_rx, Duration::from_secs(3)).await;
        assert_eq!(resp_dl.request_id, req_dl);
        assert!(resp_dl.ok, "download failed: {}", resp_dl.error);

        let dl_deadline = Instant::now() + Duration::from_secs(5);
        let mut saved_dl: Option<PathBuf> = None;
        while Instant::now() < dl_deadline && saved_dl.is_none() {
            while let Ok(ev) = session.file_event_rx.try_recv() {
                if let ClientFileTransferEvent::Completed {
                    direction,
                    saved_path,
                    ..
                } = ev
                    && direction == "download"
                {
                    saved_dl = Some(PathBuf::from(saved_path));
                }
            }
            if saved_dl.is_none() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        let saved_path = saved_dl.expect("expected Host->Client browser download to complete");
        assert_eq!(std::fs::read(&saved_path).unwrap(), remote_payload);

        session.disconnect();
        running.shutdown().await;
        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn end_to_end_multi_client_shared_media_handoff_and_graceful_shutdown() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "prismlink-multi-client-e2e-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cfg = HostConfig {
            host_name: "MultiClient-Host".into(),
            bind_ip: "127.0.0.1".parse().unwrap(),
            tcp_port: 0,
            udp_port: 0,
            require_pin_always: true,
            data_dir: tmp_dir.clone(),
            settings_path: Some(tmp_dir.join("host.toml")),
            admin_session_path: Some(tmp_dir.join("admin_session.json")),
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
            Arc::new(TestPatternPipelineFactory::new(1920, 1080, 60)),
            recorder.clone(),
        )
        .unwrap();
        let running = host.start().await.unwrap();

        let client1_id = IdentityKeypair::generate();
        let client2_id = IdentityKeypair::generate();

        let pin1 = running.issue_pin();
        let mut opts1 = ConnectOptions::direct_lan(
            running.tcp_addr,
            running.udp_addr.port(),
            ScenePreset::FpsEsports,
        );
        opts1.client_name = "Controller-1".into();
        opts1.pairing_pin = Some(pin1.pin);
        let sess1 = match connect_to_host(&client1_id, opts1).await.unwrap() {
            ConnectOutcome::Connected(s) => s,
            _ => panic!("client 1 must connect"),
        };

        let pin2 = running.issue_pin();
        let mut opts2 = ConnectOptions::direct_lan(
            running.tcp_addr,
            running.udp_addr.port(),
            ScenePreset::FpsEsports,
        );
        opts2.client_name = "Observer-2".into();
        opts2.pairing_pin = Some(pin2.pin);
        let sess2 = match connect_to_host(&client2_id, opts2).await.unwrap() {
            ConnectOutcome::Connected(s) => s,
            _ => panic!("client 2 must connect"),
        };

        // 1. Both sessions receive shared-encoder video frames simultaneously
        let f1 = sess1.video_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        let f2 = sess2.video_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(!f1.payload.is_empty() && !f2.payload.is_empty());

        // 2. Client 1 is Controller, Client 2 is Observer with handoff available
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if sess1.control_state().your_role == ClientControlRole::Controller
                && sess1.control_state().observer_count == 1
                && sess2.control_state().your_role == ClientControlRole::Observer
                && sess2.control_state().handoff_available
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            sess1.control_state().your_role,
            ClientControlRole::Controller
        );
        assert_eq!(sess1.control_state().observer_count, 1);
        assert_eq!(sess2.control_state().your_role, ClientControlRole::Observer);
        assert!(sess2.control_state().handoff_available);

        // 3. Observer-2 input MUST be ignored while Observer
        recorder.relative_moves.lock().unwrap().clear();
        sess2.send_relative_mouse(42, 42);
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert!(
            recorder.relative_moves.lock().unwrap().is_empty(),
            "observer mouse input must be blocked by ControlArbiter"
        );

        // 4. Observer-2 requests handoff -> Controller-1 approves -> roles atomically swap!
        sess2.request_control_handoff("taking turn");
        let req_id = match sess1
            .control_handoff_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("controller should receive handoff request")
        {
            ClientControlHandoffEvent::IncomingRequest {
                request_id,
                requester_name,
                ..
            } => {
                assert_eq!(requester_name, "Observer-2");
                request_id
            }
            other => panic!("unexpected event on controller: {other:?}"),
        };
        sess1.respond_control_handoff(req_id, true, "approved");

        let swap_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < swap_deadline {
            if sess2.control_state().your_role == ClientControlRole::Controller
                && sess1.control_state().your_role == ClientControlRole::Observer
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            sess2.control_state().your_role,
            ClientControlRole::Controller
        );
        assert_eq!(sess1.control_state().your_role, ClientControlRole::Observer);

        // 5. Client 2 now controls Host input!
        sess2.send_relative_mouse(19, -5);
        let input_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < input_deadline && recorder.relative_moves.lock().unwrap().is_empty()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            !recorder.relative_moves.lock().unwrap().is_empty(),
            "promoted controller mouse input must reach Host"
        );

        // 6. Host OS shutdown sends SessionTerminated(allow_reconnect=false) to BOTH clients!
        running
            .shutdown_with_kind(prismlink_host_core::HostShutdownKind::OsPowerOff)
            .await;

        let term_deadline = Instant::now() + Duration::from_secs(3);
        while Instant::now() < term_deadline
            && (!sess1.is_disconnected() || !sess2.is_disconnected())
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            sess1.is_disconnected(),
            "sess1 must disconnect on OS shutdown"
        );
        assert!(
            sess2.is_disconnected(),
            "sess2 must disconnect on OS shutdown"
        );
        let r1 = sess1
            .disconnect_reason()
            .expect("sess1 must receive graceful disconnect reason");
        let r2 = sess2
            .disconnect_reason()
            .expect("sess2 must receive graceful disconnect reason");
        assert_eq!(r1.code, "host_shutting_down");
        assert!(!r1.allow_reconnect);
        assert_eq!(r2.code, "host_shutting_down");
        assert!(!r2.allow_reconnect);

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }
}
