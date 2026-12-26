pub mod admin_http;
pub mod audit;
pub mod config;
pub mod control_arbiter;
pub mod daemon_clipboard;
mod device_policy;
pub mod error;
pub mod file_browser;
pub mod hooks;
pub mod host_settings;
pub mod identity_store;
pub mod media_hub;
pub mod pairing;
pub mod power;
pub mod runtime;
pub mod server;
pub mod test_pattern;
pub mod traits;
pub mod tray;
pub mod webrtc;
pub mod webrtc_str0m;

pub use admin_http::{
    ActiveSessionInfo, AdminHealthItem, AdminOverviewResponse, AdminSettingsPatch,
    AuthorizedClientPolicyPatch, BOOTSTRAP_TOKEN_TTL, ChatLogEntry, HostAdminHandle,
    HostEventNotification, HostEventNotifier, HostShutdownKind, ROOM_CHAT_CHANNEL_CAP,
    ROOM_CHAT_IDLE_CLEAR_SECS, ROOM_CHAT_MAX_MESSAGES, ROOM_CHAT_REPLAY_COUNT, RoomChatParticipant,
    RoomChatSnapshot, RunningAdminServer, sanitize_room_chat_text, start_admin_http_server,
};
pub use audit::{AuditLogEntry, AuditLogStore};
pub use config::{DEFAULT_ADMIN_PORT, DEFAULT_WEB_PORT, HostConfig, WaylandBackendMode};
pub use control_arbiter::{
    ControlArbiter, ControlArbiterEvent, ControlStateSnapshot, HANDOFF_REQUEST_COOLDOWN,
    HANDOFF_REQUEST_TIMEOUT, HandoffResultNotice, PendingHandoffNotice,
};
pub use error::HostError;
pub use file_browser::{FileBrowserEntryDto, FileBrowserListResult, FileBrowserService};
pub use hooks::{
    HOOK_EXECUTION_TIMEOUT, HookContext, HookOutcome, run_lifecycle_hook, sanitize_hook_env_value,
    spawn_detached_app_launch,
};
pub use host_settings::{
    AdminSessionStateFile, HostAppConfig, PersistedHostSettings, default_admin_session_path,
    default_audit_log_path, default_host_data_dir, default_host_files_dir,
    default_host_settings_path, default_system_host_name,
};
pub use identity_store::{atomic_write_secret, load_or_create_identity};
pub use media_hub::{
    LatestFrameQueue, SharedMediaHub, SharedStreamConfigEvent, SharedVirtualMicMixer,
    VideoStreamProfileKey,
};
pub use pairing::{
    ActivePinChallenge, ApprovalDecision, AuthClaim, AuthDecision, AuthorizedClient,
    DEFAULT_PIN_TTL, MAX_GLOBAL_PIN_FAILURES, PairingManager, PendingApprovalInfo, PinRateLimiter,
    PinStatusSnapshot, SessionPermissions, TrustSource, TrustStore, WebPinResult,
    hash_unattended_password, verify_unattended_password_hash,
};
pub use power::{
    HostSpeakerMuteGuard, execute_remote_power_action, lock_host_session, sync_host_autostart,
};
pub use runtime::{
    MEDIA_BRIDGE_CAPACITY, MediaThreadHandle, spawn_video_media_thread,
    spawn_video_media_thread_for_stream,
};
pub use server::{HostServer, RunningHostServer};
pub use test_pattern::TestPatternPipelineFactory;
pub use traits::{
    AudioBackend, AudioStreamHandle, CaptureCapabilities, CaptureConfig, CaptureEvent,
    CaptureSource, ClipboardBackend, ClipboardLazyFetcher, CreatedVirtualDisplay,
    CursorCaptureSnapshot, GamepadInjector, HostPlatformBundle, InputInjector,
    NoopPrivacyModeBackend, NoopSessionUnlocker, NoopVirtualCameraBackend, PipelineStep,
    PlatformHealthItem, PrivacyModeBackend, SessionUnlocker, VideoEncoder, VideoPipeline,
    VideoPipelineFactory, VirtualCameraBackend, VirtualCameraStatus, VirtualDisplayBackend,
    VirtualDisplaySpec, VirtualMicStatus,
};
pub use webrtc::{DisabledWebRtcGateway, WebRtcGatewayHook};
pub use webrtc_str0m::{RunningWebRtcGateway, Str0mWebRtcGateway};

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
            constant_fps: false,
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
                already_paired: false,
                via: TrustSource::PairingPin,
            }
        );

        // TrustStore TOML roundtrip preserves authorized LAN client
        let toml_text = mgr.trust_store().to_toml_string().unwrap();
        let reloaded = TrustStore::from_toml_str(&toml_text).unwrap();
        assert!(reloaded.is_authorized(&client_lan.node_id(), &client_lan.public_key_bytes()));

        // 3. Same Tailscale user (non-shared, non-tagged) -> dynamic per-session auto-trust by default!
        let whois_same = TailscaleWhoIs {
            user_id: 1001,
            login_name: "alice@example.com".into(),
            display_name: "Alice".into(),
            node_name: "alice-phone.ts.net".into(),
            is_shared_in: false,
            is_tagged: false,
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
                newly_paired: false,
                already_paired: false,
                via: TrustSource::TailscaleWhoIs,
            }
        );
        // Safe default does NOT persist TailscaleWhoIs to TrustStore
        assert!(!mgr.trust_store().is_authorized(
            &client_ts_same.node_id(),
            &client_ts_same.public_key_bytes()
        ));

        // 3b. When user explicitly opts in (`persist_tailscale_whois = true`), it persists.
        assert_eq!(
            mgr.evaluate_client_with_policy(
                t0 + Duration::from_secs(15),
                std::net::IpAddr::V4(std::net::Ipv4Addr::new(100, 64, 0, 2)),
                &client_ts_same.public_key_bytes(),
                "AlicePhone",
                &AuthClaim::TailscaleWhoIs,
                Some(&whois_same),
                Some(1001),
                false,
                true,
            ),
            AuthDecision::Accepted {
                newly_paired: true,
                already_paired: false,
                via: TrustSource::TailscaleWhoIs,
            }
        );
        assert!(mgr.trust_store().is_authorized(
            &client_ts_same.node_id(),
            &client_ts_same.public_key_bytes()
        ));

        // 3c. Tagged Tailscale peer or tagged Host MUST NEVER auto-trust (H-5)!
        let client_tagged = IdentityKeypair::generate();
        let whois_tagged = TailscaleWhoIs {
            is_tagged: true,
            ..whois_same.clone()
        };
        assert_eq!(
            mgr.evaluate_client_with_policy(
                t0 + Duration::from_secs(16),
                std::net::IpAddr::V4(std::net::Ipv4Addr::new(100, 64, 0, 9)),
                &client_tagged.public_key_bytes(),
                "TaggedServer",
                &AuthClaim::TailscaleWhoIs,
                Some(&whois_tagged),
                Some(1001),
                false,
                true,
            ),
            AuthDecision::PinRequired
        );
        assert_eq!(
            mgr.evaluate_client_with_policy(
                t0 + Duration::from_secs(16),
                std::net::IpAddr::V4(std::net::Ipv4Addr::new(100, 64, 0, 10)),
                &client_tagged.public_key_bytes(),
                "PeerToTaggedHost",
                &AuthClaim::TailscaleWhoIs,
                Some(&whois_same),
                Some(1001),
                true,
                true,
            ),
            AuthDecision::PinRequired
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

    #[test]
    fn pin_rate_limiter_burns_pin_after_five_failures_across_tcp_and_webrtc() {
        let host = IdentityKeypair::generate();
        let attacker = IdentityKeypair::generate();
        let mut mgr = PairingManager::new(host.node_id(), true, TrustStore::new());
        let t0 = Instant::now();
        let challenge = mgr.issue_pin(t0);
        let wrong = if challenge.pin == "000000" {
            "111111"
        } else {
            "000000"
        };

        // Mix 3 failed native TCP guesses + 2 failed WebRTC guesses from DIFFERENT IPs = 5 total -> burns PIN!
        for i in 1u8..=3 {
            let ip = std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, i));
            assert_eq!(
                mgr.evaluate_client_with_policy(
                    t0 + Duration::from_secs(u64::from(i)),
                    ip,
                    &attacker.public_key_bytes(),
                    "Brute",
                    &AuthClaim::PairingPin(wrong.to_owned()),
                    None,
                    None,
                    false,
                    false,
                ),
                AuthDecision::PinInvalid
            );
        }
        for i in 4u8..=5 {
            let ip = std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, i));
            assert_eq!(
                mgr.verify_web_pin_for_ip(t0 + Duration::from_secs(u64::from(i)), ip, wrong),
                WebPinResult::Invalid
            );
        }

        // Now even the CORRECT PIN from a clean IP MUST be rejected because the PIN was burned!
        let clean_ip = std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 99));
        assert_eq!(
            mgr.evaluate_client_with_policy(
                t0 + Duration::from_secs(6),
                clean_ip,
                &attacker.public_key_bytes(),
                "LateGuess",
                &AuthClaim::PairingPin(challenge.pin),
                None,
                None,
                false,
                false,
            ),
            AuthDecision::PinRequired
        );

        // Same IP hitting 5 failures gets RateLimited!
        let spam_ip = std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 1, 50));
        let _ = mgr.issue_pin(t0 + Duration::from_secs(10));
        for k in 0..5u64 {
            let _ = mgr.evaluate_client_with_policy(
                t0 + Duration::from_secs(11 + k),
                spam_ip,
                &attacker.public_key_bytes(),
                "Spam",
                &AuthClaim::PairingPin(wrong.to_owned()),
                None,
                None,
                false,
                false,
            );
        }
        assert!(matches!(
            mgr.evaluate_client_with_policy(
                t0 + Duration::from_secs(17),
                spam_ip,
                &attacker.public_key_bytes(),
                "Spam",
                &AuthClaim::PairingPin("123456".into()),
                None,
                None,
                false,
                false,
            ),
            AuthDecision::RateLimited { .. }
        ));
    }

    #[test]
    fn tailscale_whois_rejects_tagged_nodes_and_honors_persist_toggle() {
        let host = IdentityKeypair::generate();
        let client_tagged = IdentityKeypair::generate();
        let client_ephemeral = IdentityKeypair::generate();
        let client_persisted = IdentityKeypair::generate();
        let t0 = Instant::now();
        let ip = std::net::IpAddr::V4(std::net::Ipv4Addr::new(100, 64, 0, 10));

        let mut mgr = PairingManager::new(host.node_id(), false, TrustStore::new());

        // 1. Tagged client node MUST be rejected even when user_id matches (H-5).
        let tagged_whois = TailscaleWhoIs {
            node_name: "ci-runner".into(),
            user_id: 1001,
            login_name: "tagged-devices".into(),
            display_name: "CI Runner".into(),
            is_shared_in: false,
            is_tagged: true,
        };
        assert_eq!(
            mgr.evaluate_client_with_policy(
                t0,
                ip,
                &client_tagged.public_key_bytes(),
                "CIRunner",
                &AuthClaim::TailscaleWhoIs,
                Some(&tagged_whois),
                Some(1001),
                false,
                true,
            ),
            AuthDecision::PinRequired
        );

        // 2. Tagged host node MUST also reject WhoIs auto-trust (H-5).
        let clean_whois = TailscaleWhoIs {
            node_name: "alice-laptop".into(),
            user_id: 1001,
            login_name: "alice@example.com".into(),
            display_name: "Alice".into(),
            is_shared_in: false,
            is_tagged: false,
        };
        assert_eq!(
            mgr.evaluate_client_with_policy(
                t0,
                ip,
                &client_ephemeral.public_key_bytes(),
                "AliceLaptop",
                &AuthClaim::TailscaleWhoIs,
                Some(&clean_whois),
                Some(1001),
                true, // host_is_tagged!
                false,
            ),
            AuthDecision::PinRequired
        );

        // 3. Default persist_tailscale_whois = false -> accepted dynamically, NOT written to trust store!
        assert_eq!(
            mgr.evaluate_client_with_policy(
                t0,
                ip,
                &client_ephemeral.public_key_bytes(),
                "AliceLaptop",
                &AuthClaim::TailscaleWhoIs,
                Some(&clean_whois),
                Some(1001),
                false,
                false,
            ),
            AuthDecision::Accepted {
                newly_paired: false,
                already_paired: false,
                via: TrustSource::TailscaleWhoIs,
            }
        );
        assert!(
            !mgr.trust_store().is_authorized(
                &client_ephemeral.node_id(),
                &client_ephemeral.public_key_bytes(),
            ),
            "dynamic Tailscale WhoIs trust must NOT persist to trust store when disabled"
        );

        // 4. Opt-in persist_tailscale_whois = true -> persists to trust store.
        assert_eq!(
            mgr.evaluate_client_with_policy(
                t0,
                ip,
                &client_persisted.public_key_bytes(),
                "AliceDesktop",
                &AuthClaim::TailscaleWhoIs,
                Some(&clean_whois),
                Some(1001),
                false,
                true,
            ),
            AuthDecision::Accepted {
                newly_paired: true,
                already_paired: false,
                via: TrustSource::TailscaleWhoIs,
            }
        );
        assert!(mgr.trust_store().is_authorized(
            &client_persisted.node_id(),
            &client_persisted.public_key_bytes(),
        ));

        // H-1: rollback_auth_failure only removes the single pre-reserved attempt, never prior strikes.
        let test_ip = std::net::IpAddr::V4(std::net::Ipv4Addr::new(192, 168, 99, 10));
        for _ in 0..4 {
            mgr.record_auth_failure(test_ip, t0);
        }
        assert!(mgr.check_rate_limit(test_ip, t0).is_none());
        // Simulate 5th attempt pre-reserved then rolled back due to Argon2id semaphore timeout:
        mgr.record_auth_failure(test_ip, t0);
        assert!(mgr.check_rate_limit(test_ip, t0).is_some());
        mgr.rollback_auth_failure(test_ip);
        assert!(
            mgr.check_rate_limit(test_ip, t0).is_none(),
            "rolling back single timed-out reservation restores 4 strikes"
        );
        // One more real failure MUST immediately trigger the 5-strike lockout (proving prior 4 survived)!
        mgr.record_auth_failure(test_ip, t0);
        assert!(
            mgr.check_rate_limit(test_ip, t0).is_some(),
            "prior 4 strikes must NOT have been wiped by rollback_auth_failure"
        );

        // H-4: Dual-bucket password rate limiter blocks rotating relayed Ed25519 keys from same client_ip
        let relay_client_ip = std::net::IpAddr::V4(std::net::Ipv4Addr::new(203, 0, 113, 42));
        for i in 0..5u8 {
            let synth_node_ip = std::net::IpAddr::V6(std::net::Ipv6Addr::new(
                0xfd70,
                0,
                0,
                0,
                0,
                0,
                0,
                u16::from(i) + 1,
            ));
            assert!(
                mgr.check_password_rate_limit(synth_node_ip, Some(relay_client_ip), t0)
                    .is_none()
            );
            mgr.reserve_password_attempt(synth_node_ip, Some(relay_client_ip), t0);
        }
        let fresh_synth =
            std::net::IpAddr::V6(std::net::Ipv6Addr::new(0xfd70, 0, 0, 0, 0, 0, 0, 99));
        assert!(
            mgr.check_password_rate_limit(fresh_synth, Some(relay_client_ip), t0)
                .is_some(),
            "fresh relayed keypair from same client_ip must be blocked after 5 failures"
        );
    }
}
