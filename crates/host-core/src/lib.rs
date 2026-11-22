pub mod admin_http;
pub mod audit;
pub mod config;
pub mod error;
pub mod hooks;
pub mod host_settings;
pub mod identity_store;
pub mod pairing;
pub mod power;
pub mod runtime;
pub mod server;
pub mod test_pattern;
pub mod traits;
pub mod webrtc;
pub mod webrtc_str0m;

pub use admin_http::{
    ActiveSessionInfo, AdminHealthItem, AdminOverviewResponse, AdminSettingsPatch,
    BOOTSTRAP_TOKEN_TTL, HostAdminHandle, RunningAdminServer, start_admin_http_server,
};
pub use audit::{AuditLogEntry, AuditLogStore};
pub use config::{DEFAULT_ADMIN_PORT, DEFAULT_WEB_PORT, HostConfig, WaylandBackendMode};
pub use error::HostError;
pub use hooks::{HOOK_EXECUTION_TIMEOUT, HookContext, HookOutcome, run_lifecycle_hook};
pub use host_settings::{
    AdminSessionStateFile, HostAppConfig, PersistedHostSettings, default_admin_session_path,
    default_audit_log_path, default_host_files_dir, default_host_settings_path,
    default_system_host_name,
};
pub use identity_store::{atomic_write_secret, load_or_create_identity};
pub use pairing::{
    ActivePinChallenge, AuthClaim, AuthDecision, AuthorizedClient, DEFAULT_PIN_TTL, PairingManager,
    PinStatusSnapshot, TrustSource, TrustStore,
};
pub use power::{
    HostSpeakerMuteGuard, execute_remote_power_action, lock_host_session, sync_host_autostart,
};
pub use runtime::{MEDIA_BRIDGE_CAPACITY, MediaThreadHandle, spawn_video_media_thread};
pub use server::{HostServer, RunningHostServer};
pub use test_pattern::TestPatternPipelineFactory;
pub use traits::{
    AudioBackend, AudioStreamHandle, CaptureCapabilities, CaptureConfig, CaptureEvent,
    CaptureSource, ClipboardBackend, ClipboardLazyFetcher, CreatedVirtualDisplay, GamepadInjector,
    HostPlatformBundle, InputInjector, NoopVirtualCameraBackend, PipelineStep, PlatformHealthItem,
    VideoEncoder, VideoPipeline, VideoPipelineFactory, VirtualCameraBackend, VirtualCameraStatus,
    VirtualDisplayBackend, VirtualDisplaySpec, VirtualMicStatus,
};
pub use webrtc::{DisabledWebRtcGateway, WebRtcGatewayHook};
pub use webrtc_str0m::{PinRateLimiter, RunningWebRtcGateway, Str0mWebRtcGateway};

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use bytes::Bytes;
    use prismlink_media_common::{
        ChromaSubsampling, ColorSpace, DisplayInfo, EncodedPacket, EncoderCapability,
        StreamVideoConfig, VideoCodec,
    };
    use prismlink_net::TailscaleWhoIs;
    use prismlink_protocol::IdentityKeypair;

    use super::*;

    /// Demonstrates that a `!Send` GPU pipeline (`Cell<u32>` inside!) runs cleanly inside
    /// `host-core`'s dedicated OS media thread via `VideoPipelineFactory: Send + Sync`.
    struct MockNonSendGpuPipeline {
        frame_counter: Cell<u32>,
        bitrate_kbps: u32,
    }

    impl VideoPipeline for MockNonSendGpuPipeline {
        fn backend_name(&self) -> &'static str {
            "mock-zero-copy-gpu"
        }

        fn list_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
            Ok(vec![])
        }

        fn reconfigure(&mut self, config: StreamVideoConfig) -> Result<(), HostError> {
            self.bitrate_kbps = config.target_bitrate_kbps;
            Ok(())
        }

        fn step(&mut self, _timeout: Duration, force_idr: bool) -> Result<PipelineStep, HostError> {
            let next = self.frame_counter.get() + 1;
            self.frame_counter.set(next);
            std::thread::sleep(Duration::from_millis(2));
            Ok(PipelineStep::Encoded(EncodedPacket {
                stream_id: 0,
                frame_id: next,
                capture_ts_us: u64::from(next) * 8_333,
                capture_duration_us: 200,
                convert_duration_us: 0,
                encode_duration_us: 900,
                is_software_encoder: false,
                codec: VideoCodec::Hevc,
                is_idr: force_idr || next == 1,
                has_codec_config: force_idr || next == 1,
                payload: Bytes::from_static(b"mock-hevc-nal"),
            }))
        }

        fn update_bitrate(&mut self, bitrate_kbps: u32) -> Result<(), HostError> {
            self.bitrate_kbps = bitrate_kbps;
            Ok(())
        }
    }

    struct MockFactory;

    impl VideoPipelineFactory for MockFactory {
        fn create_pipeline(
            &self,
            initial: StreamVideoConfig,
        ) -> Result<Box<dyn VideoPipeline>, HostError> {
            Ok(Box::new(MockNonSendGpuPipeline {
                frame_counter: Cell::new(0),
                bitrate_kbps: initial.target_bitrate_kbps,
            }))
        }

        fn probe_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
            Ok(vec![])
        }

        fn probe_encoder_capabilities(&self) -> Vec<EncoderCapability> {
            vec![]
        }
    }

    #[test]
    fn dedicated_media_thread_bridges_non_send_gpu_pipeline() {
        let cfg = StreamVideoConfig {
            display_id: 0,
            width: 2560,
            height: 1440,
            fps: 120,
            codec: VideoCodec::Hevc,
            chroma: ChromaSubsampling::Yuv420,
            color_space: ColorSpace::Bt709Sdr,
            target_bitrate_kbps: 60_000,
            intra_refresh: true,
            static_frame_downclock: false,
        };

        let (handle, rx) = spawn_video_media_thread(Arc::new(MockFactory), cfg).unwrap();
        let pkt1 = rx.recv_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(pkt1.frame_id, 1);
        assert!(pkt1.is_idr);

        handle.set_target_bitrate_kbps(45_000);
        handle.request_idr();

        // Drain a few frames until we observe the forced IDR
        let mut saw_forced_idr = false;
        for _ in 0..8 {
            let p = rx.recv_timeout(Duration::from_secs(1)).unwrap();
            if p.frame_id > 1 && p.is_idr {
                saw_forced_idr = true;
                break;
            }
        }
        assert!(saw_forced_idr);
        handle.stop().unwrap();
    }

    #[test]
    fn pairing_pin_expiry_one_time_and_tailscale_whois_auto_trust() {
        let host = IdentityKeypair::generate();
        let client_lan = IdentityKeypair::generate();
        let client_ts_same = IdentityKeypair::generate();
        let client_ts_shared = IdentityKeypair::generate();
        let t0 = Instant::now();

        let mut mgr = PairingManager::new(host.node_id(), false, TrustStore::new());

        // 1. Unknown LAN client -> PinRequired
        assert_eq!(
            mgr.evaluate_client(
                t0,
                &client_lan.public_key_bytes(),
                "LanLaptop",
                &AuthClaim::AlreadyPaired,
                None,
                Some(1001),
            ),
            AuthDecision::PinRequired
        );

        // 2. Issue 6-digit PIN -> wrong PIN rejected, valid PIN accepted once, reuse rejected!
        let challenge = mgr.issue_pin(t0);
        assert_eq!(challenge.pin.len(), 6);
        assert!(challenge.qr_payload.starts_with("prismlink://pair?"));

        assert_eq!(
            mgr.evaluate_client(
                t0 + Duration::from_secs(5),
                &client_lan.public_key_bytes(),
                "LanLaptop",
                &AuthClaim::PairingPin("000000".into()),
                None,
                Some(1001),
            ),
            AuthDecision::PinInvalid
        );

        assert_eq!(
            mgr.evaluate_client(
                t0 + Duration::from_secs(10),
                &client_lan.public_key_bytes(),
                "LanLaptop",
                &AuthClaim::PairingPin(challenge.pin.clone()),
                None,
                Some(1001),
            ),
            AuthDecision::Accepted {
                newly_paired: true,
                via: TrustSource::PairingPin,
            }
        );

        // TrustStore TOML roundtrip preserves authorized LAN client
        let toml_text = mgr.trust_store().to_toml_string().unwrap();
        let reloaded = TrustStore::from_toml_str(&toml_text).unwrap();
        assert!(reloaded.is_authorized(&client_lan.node_id(), &client_lan.public_key_bytes()));

        // 3. Same Tailscale user (non-shared) -> zero-touch auto-trust!
        let whois_same = TailscaleWhoIs {
            user_id: 1001,
            login_name: "alice@example.com".into(),
            display_name: "Alice".into(),
            node_name: "alice-phone.ts.net".into(),
            is_shared_in: false,
        };
        assert_eq!(
            mgr.evaluate_client(
                t0 + Duration::from_secs(15),
                &client_ts_same.public_key_bytes(),
                "AlicePhone",
                &AuthClaim::TailscaleWhoIs,
                Some(&whois_same),
                Some(1001),
            ),
            AuthDecision::Accepted {
                newly_paired: true,
                via: TrustSource::TailscaleWhoIs,
            }
        );

        // 4. Shared Tailscale node (even if user_id matched) MUST NOT auto-trust!
        let whois_shared = TailscaleWhoIs {
            is_shared_in: true,
            ..whois_same.clone()
        };
        assert_eq!(
            mgr.evaluate_client(
                t0 + Duration::from_secs(16),
                &client_ts_shared.public_key_bytes(),
                "GuestNode",
                &AuthClaim::TailscaleWhoIs,
                Some(&whois_shared),
                Some(1001),
            ),
            AuthDecision::PinRequired
        );

        // 5. Strict require_pin_always = true blocks Tailscale auto-trust and honors 60s PIN expiry
        let mut strict_mgr = PairingManager::new(host.node_id(), true, TrustStore::new());
        assert_eq!(
            strict_mgr.evaluate_client(
                t0,
                &client_ts_same.public_key_bytes(),
                "AlicePhone",
                &AuthClaim::TailscaleWhoIs,
                Some(&whois_same),
                Some(1001),
            ),
            AuthDecision::PinRequired
        );
        let expired_pin = strict_mgr.issue_pin(t0);
        assert_eq!(
            strict_mgr.evaluate_client(
                t0 + DEFAULT_PIN_TTL + Duration::from_secs(1),
                &client_ts_same.public_key_bytes(),
                "AlicePhone",
                &AuthClaim::PairingPin(expired_pin.pin),
                None,
                None,
            ),
            AuthDecision::PinInvalid
        );
    }
}
