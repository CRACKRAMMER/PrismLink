use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use prismlink_media_common::{
    AbrController, AudioCaptureConfig, AudioChannelLayout, AudioJitterDecoder, AudioPcmFrame,
    CAMERA_WIRE_CODEC_H264, CAMERA_WIRE_CODEC_RAW_I420, CameraFrameI420, CameraUplinkReassembler,
    ChromaSubsampling, ClipboardFormatMeta, ClipboardOfferMeta, ClipboardSyncEngine, ColorSpace,
    DisplayInfo, EncodedAudioPacket, FILE_TRANSFER_CHUNK_BYTES, FileRatePacer, GamepadHapticsEvent,
    GamepadKind, GamepadState, HighFreqInputRecord, IncomingFileReceiver, LocalClipboardDecision,
    MouseButton, NetworkTelemetry, StreamVideoConfig, VideoCodec, VirtualMicConfig,
    decode_audio_datagram, decode_high_freq_batch, encode_audio_datagram, encode_haptics_datagram,
};
use prismlink_net::{
    LineReader, MdnsDiscoveryProvider, PeerTrustPolicy, RECOMMENDED_UDP_BUF_BYTES, RelayUdpTicket,
    TailscaleLocalApi, TcpMuxReader, bind_tuned_udp_socket, build_tls13_server_config,
    clone_std_udp_socket, compute_relay_hmac_hex, decode_hex, decode_relay_challenge,
    detect_primary_lan_mac, encode_hex, encode_relay_response, export_pake_channel_binding,
    export_udp_session_secrets, extract_peer_ed25519_identity, handle_probe_datagram_with_info,
    read_line_unbuffered, read_tcp_mux_frame_limited, relay_accept_tunnel_signing_bytes,
    relay_register_canonical_digest, resolve_relay_addr, send_host_udp_keepalive,
    send_udp_batch_std, unwrap_relay_udp_packet, wrap_relay_udp_packet, wrap_relay_udp_packet_into,
    write_tcp_mux_frame,
};
use prismlink_protocol::proto::{
    self, AuthStatus, Capabilities, ClientHello, ControlEnvelope, HostHello, NegotiatedSession,
    PakeConfirm, RemotePowerAction, SpecialKeyAction, VideoCodecCapability, client_auth_claim,
    control_envelope,
};
use prismlink_protocol::{
    ChannelId, DiscreteEventKind, DiscreteInputReceiver, IdentityKeypair, LinkProfile,
    LinkProfileKind, NodeId, OuterHeader, PROTOCOL_VERSION, PrismPakeSession, ProbeHostInfo,
    SessionRole, StatefulFecEncoder, TcpMuxFrame, UdpCipherSession, UdpPacketType, UdpTxCipher,
    negotiate_capabilities, outer_flags, video_flags,
};
use prost::Message;
use rand::RngCore;
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{Mutex as AsyncMutex, Semaphore, mpsc, watch};
use tokio_rustls::TlsAcceptor;
use tracing::{debug, info, warn};

use crate::admin_http::{
    ActiveNativeSessionEntry, ActiveSessionInfo, DynamicWebRtcProxy, HostAdminHandle,
    HostAdminState, NetworkRebindRequest, build_admin_state, start_admin_http_server,
    unix_now_secs,
};
use crate::config::HostConfig;
use crate::error::HostError;
use crate::file_browser::FileBrowserService;
use crate::hooks::{
    HookContext, run_lifecycle_hook, spawn_detached_app_launch, terminate_launched_app_group,
};
use crate::host_settings::{
    PersistedHostSettings, default_admin_session_path, default_host_settings_path,
};
use crate::identity_store::load_or_create_identity;
use crate::media_hub::{LatestFrameQueue, SharedMediaHub, SharedStreamConfigEvent};
use crate::pairing::{
    ActivePinChallenge, ApprovalDecision, AuthClaim, AuthDecision, PairingManager,
    SessionPermissions, TrustSource, TrustStore, verify_unattended_password_hash,
};
use crate::power::{HostSpeakerMuteGuard, execute_remote_power_action, lock_host_session};
use crate::traits::{
    AudioBackend, AudioStreamHandle, ClipboardBackend, ClipboardLazyFetcher, CreatedVirtualDisplay,
    GamepadInjector, InputInjector, NoopPrivacyModeBackend, NoopSessionUnlocker,
    NoopVirtualCameraBackend, PlatformHealthItem, PrivacyModeBackend, SessionUnlocker,
    VideoPipelineFactory, VirtualCameraBackend, VirtualDisplayBackend, VirtualDisplaySpec,
    VirtualMicStatus,
};
use crate::webrtc::{DisabledWebRtcGateway, WebRtcGatewayHook};
use crate::webrtc_str0m::Str0mWebRtcGateway;

struct DisabledAudioBackend;

impl AudioBackend for DisabledAudioBackend {
    fn start_system_capture(
        &self,
        _config: AudioCaptureConfig,
        _pcm_tx: crossbeam_channel::Sender<AudioPcmFrame>,
    ) -> Result<Box<dyn AudioStreamHandle>, HostError> {
        Err(HostError::Unsupported(
            "audio backend not configured".into(),
        ))
    }

    fn start_virtual_mic(
        &self,
        _config: VirtualMicConfig,
        _pcm_rx: crossbeam_channel::Receiver<AudioPcmFrame>,
    ) -> Result<Box<dyn AudioStreamHandle>, HostError> {
        Err(HostError::Unsupported("virtual mic not configured".into()))
    }

    fn check_virtual_mic_readiness(&self) -> VirtualMicStatus {
        VirtualMicStatus::MissingDriver {
            guidance: "virtual mic will be enabled in Phase 3".into(),
        }
    }
}

struct DisabledGamepadInjector;

impl GamepadInjector for DisabledGamepadInjector {
    fn is_supported(&self) -> bool {
        false
    }
    fn max_slots(&self) -> u8 {
        0
    }
    fn attach(&self, _slot: u8, _kind: GamepadKind) -> Result<(), HostError> {
        Err(HostError::Unsupported("gamepad injector disabled".into()))
    }
    fn detach(&self, _slot: u8) -> Result<(), HostError> {
        Ok(())
    }
    fn update_state(&self, _slot: u8, _state: &GamepadState) -> Result<(), HostError> {
        Ok(())
    }
    fn poll_haptics(&self) -> Vec<GamepadHapticsEvent> {
        Vec::new()
    }
}

struct DisabledVirtualDisplayBackend;

impl VirtualDisplayBackend for DisabledVirtualDisplayBackend {
    fn is_supported(&self) -> bool {
        false
    }

    fn create_virtual_display(
        &self,
        _spec: VirtualDisplaySpec,
    ) -> Result<CreatedVirtualDisplay, HostError> {
        Err(HostError::Unsupported(
            "virtual display backend not configured on this host".into(),
        ))
    }

    fn destroy_virtual_display(&self, _display_id: u32) -> Result<(), HostError> {
        Ok(())
    }
}

type SessionDatagram = (Bytes, SocketAddr, Option<u64>);
type SessionRegistry = Arc<RwLock<HashMap<u64, mpsc::Sender<SessionDatagram>>>>;

/// Handle to a running `HostServer` exposing bound addresses, NodeId, Admin control plane, PIN issuance, and clean shutdown.
pub struct RunningHostServer {
    pub host_id: NodeId,
    pub tcp_addr: SocketAddr,
    pub udp_addr: SocketAddr,
    pub web_addr: Option<SocketAddr>,
    pub admin_addr: Option<SocketAddr>,
    pairing: Arc<Mutex<PairingManager>>,
    admin_handle: HostAdminHandle,
    shutdown_tx: watch::Sender<bool>,
    join: tokio::task::JoinHandle<()>,
}

impl RunningHostServer {
    pub fn issue_pin(&self) -> ActivePinChallenge {
        self.pairing.lock().unwrap().issue_pin(Instant::now())
    }

    pub fn admin_handle(&self) -> HostAdminHandle {
        self.admin_handle.clone()
    }

    /// Resolves once shutdown is requested from Tray, `/admin/api/shutdown`, or programmatic call.
    pub async fn wait_for_shutdown_request(&self) {
        let mut rx = self.shutdown_tx.subscribe();
        while !*rx.borrow() {
            if rx.changed().await.is_err() {
                break;
            }
        }
    }

    pub async fn shutdown(self) {
        let kind = self.admin_handle.current_shutdown_kind();
        self.shutdown_with_kind(kind).await;
    }

    /// Gracefully shut down the Host server, notifying all active clients with an explicit
    /// `SessionTerminated` frame (TCP + redundant encrypted UDP burst) and sending an RFC 6762
    /// TTL=0 mDNS Goodbye packet before releasing sockets and stopping the runtime.
    pub async fn shutdown_with_kind(self, kind: crate::HostShutdownKind) {
        self.admin_handle.request_shutdown_with_kind(kind);
        // Wait briefly (up to 450ms) so active client session tasks flush TCP `SessionTerminated`,
        // send redundant UDP `[0x03, reason]` packets, and release held OS inputs cleanly.
        let drain_deadline = tokio::time::Instant::now() + Duration::from_millis(450);
        while self
            .admin_handle
            .state
            .active_native_tasks
            .load(Ordering::Acquire)
            > 0
        {
            let rem = drain_deadline.saturating_duration_since(tokio::time::Instant::now());
            if rem.is_zero() {
                break;
            }
            let _ = tokio::time::timeout(
                rem,
                self.admin_handle.state.sessions_drained_notify.notified(),
            )
            .await;
        }
        if let Some(admin) = self
            .admin_handle
            .state
            .admin_server_slot
            .lock()
            .await
            .take()
        {
            admin.stop();
        }
        {
            let mut slot = self.admin_handle.state.webrtc_slot.lock().await;
            self.admin_handle
                .state
                .dynamic_webrtc_hook
                .set_gateway(None);
            slot.gateway = None;
            if let Some(gw) = slot.running.take() {
                gw.stop();
            }
        }
        let _ = self.shutdown_tx.send(true);
        let _ = self.join.await;
    }
}

/// Platform-agnostic live streaming host server orchestrating TLS 1.3 + RFC 5705 EKM +
/// FEC-then-Encrypt UDP media pacer + UDP relative mouse / discrete input injection.
pub struct HostServer {
    config: HostConfig,
    identity: IdentityKeypair,
    platform_os: proto::PlatformOs,
    video_factory: Arc<dyn VideoPipelineFactory>,
    input: Arc<dyn InputInjector>,
    audio: Arc<dyn AudioBackend>,
    audio_enabled: bool,
    gamepad: Arc<dyn GamepadInjector>,
    clipboard: Option<Arc<dyn ClipboardBackend>>,
    lazy_clipboard_fallback: Option<crate::daemon_clipboard::ClipboardFallbackFactory>,
    use_daemon_clipboard_bridge: bool,
    virtual_display: Arc<dyn VirtualDisplayBackend>,
    virtual_camera: Arc<dyn VirtualCameraBackend>,
    privacy: Arc<dyn PrivacyModeBackend>,
    session_unlocker: Arc<dyn SessionUnlocker>,
    health_checks: Vec<PlatformHealthItem>,
    webrtc: Arc<dyn WebRtcGatewayHook>,
    pairing: Arc<Mutex<PairingManager>>,
}

impl HostServer {
    /// Native applications share policy and identity with their user-session peer service.
    pub fn new_managed(
        config: HostConfig,
        platform_os: proto::PlatformOs,
        video_factory: Arc<dyn VideoPipelineFactory>,
        input: Arc<dyn InputInjector>,
    ) -> Result<Self, HostError> {
        prismlink_plugin_core::migrate_v02_config_dir(&config.data_dir)
            .map_err(|e| HostError::Config(e.to_string()))?;
        Self::new(config, platform_os, video_factory, input)
    }

    pub fn new(
        config: HostConfig,
        platform_os: proto::PlatformOs,
        video_factory: Arc<dyn VideoPipelineFactory>,
        input: Arc<dyn InputInjector>,
    ) -> Result<Self, HostError> {
        let identity = load_or_create_identity(&config.identity_key_path())?;
        let trust_store = TrustStore::load_from_path(&config.authorized_clients_path())?;
        let pairing = Arc::new(Mutex::new(PairingManager::new(
            identity.node_id(),
            config.require_pin_always,
            trust_store,
        )));
        let policy = config.data_dir.join("paired_devices.toml");
        if policy.try_exists()? {
            pairing.lock().unwrap().policy_path = Some(policy);
        }

        Ok(Self {
            config,
            identity,
            platform_os,
            video_factory,
            input,
            audio: Arc::new(DisabledAudioBackend),
            audio_enabled: false,
            gamepad: Arc::new(DisabledGamepadInjector),
            clipboard: None,
            lazy_clipboard_fallback: None,
            use_daemon_clipboard_bridge: false,
            virtual_display: Arc::new(DisabledVirtualDisplayBackend),
            virtual_camera: Arc::new(NoopVirtualCameraBackend),
            privacy: Arc::new(NoopPrivacyModeBackend),
            session_unlocker: Arc::new(NoopSessionUnlocker),
            health_checks: Vec::new(),
            webrtc: Arc::new(DisabledWebRtcGateway),
            pairing,
        })
    }

    pub fn with_audio(mut self, audio: Arc<dyn AudioBackend>) -> Self {
        self.audio = audio;
        self.audio_enabled = true;
        self
    }

    pub fn with_gamepad(mut self, gamepad: Arc<dyn GamepadInjector>) -> Self {
        self.gamepad = gamepad;
        self
    }

    pub fn with_clipboard(mut self, clipboard: Arc<dyn ClipboardBackend>) -> Self {
        self.clipboard = Some(clipboard);
        self
    }

    /// Supply a lazy fallback factory used ONLY if `PeerDaemon` is offline (prevents spawning
    /// duplicate OS clipboard watcher threads on macOS/Windows when the daemon is running).
    pub fn with_lazy_clipboard_fallback(
        mut self,
        factory: crate::daemon_clipboard::ClipboardFallbackFactory,
    ) -> Self {
        self.lazy_clipboard_fallback = Some(factory);
        self
    }

    pub fn with_daemon_clipboard_bridge(mut self, enabled: bool) -> Self {
        self.use_daemon_clipboard_bridge = enabled;
        self
    }

    pub fn with_virtual_display(mut self, virtual_display: Arc<dyn VirtualDisplayBackend>) -> Self {
        self.virtual_display = virtual_display;
        self
    }

    pub fn with_virtual_camera(mut self, virtual_camera: Arc<dyn VirtualCameraBackend>) -> Self {
        self.virtual_camera = virtual_camera;
        self
    }

    pub fn with_privacy_backend(mut self, privacy: Arc<dyn PrivacyModeBackend>) -> Self {
        self.privacy = privacy;
        self
    }

    pub fn with_session_unlocker(mut self, unlocker: Arc<dyn SessionUnlocker>) -> Self {
        self.session_unlocker = unlocker;
        self
    }

    pub fn with_webrtc(mut self, webrtc: Arc<dyn WebRtcGatewayHook>) -> Self {
        self.webrtc = webrtc;
        self
    }

    pub fn with_health_checks(mut self, checks: Vec<PlatformHealthItem>) -> Self {
        self.health_checks = checks;
        self
    }

    pub fn host_id(&self) -> NodeId {
        self.identity.node_id()
    }

    pub fn pairing_manager(&self) -> Arc<Mutex<PairingManager>> {
        self.pairing.clone()
    }

    /// Start the TCP TLS 1.3 listener, tuned 4–8MB UDP probe/data router, and optional mDNS service
    /// supervised by a live port-rebind loop (zero hardcoding, atomic rollback on conflict).
    pub async fn start(self) -> Result<RunningHostServer, HostError> {
        let host_id = self.identity.node_id();
        let mut tcp_listener = TcpListener::bind(self.config.tcp_bind_addr()).await?;
        let tcp_addr = tcp_listener.local_addr()?;

        let (udp_sock_init, buf_report) =
            bind_tuned_udp_socket(self.config.udp_bind_addr(), RECOMMENDED_UDP_BUF_BYTES)?;
        let udp_addr = udp_sock_init.local_addr()?;
        let udp_sock_init = Arc::new(udp_sock_init);
        let udp_sock_slot: Arc<RwLock<Arc<UdpSocket>>> =
            Arc::new(RwLock::new(udp_sock_init.clone()));

        info!(
            %host_id,
            fingerprint = %host_id.short_fingerprint(),
            %tcp_addr,
            %udp_addr,
            udp_rcvbuf = buf_report.actual_recv_bytes,
            udp_sndbuf = buf_report.actual_send_bytes,
            "PrismLink HostServer listening"
        );

        if self.config.issue_pin_on_start {
            let challenge = self.pairing.lock().unwrap().issue_pin(Instant::now());
            // Security (L-1): never log plaintext 6-digit PIN or pairing URI to INFO logs / journald.
            info!(
                expires_unix_secs = challenge.expires_unix_secs,
                "Active 60s pairing PIN issued (inspect via local /admin console or system tray)"
            );
        }

        let os_label = match self.platform_os {
            proto::PlatformOs::Linux => "linux",
            proto::PlatformOs::Windows => "windows",
            proto::PlatformOs::Macos => "macos",
            proto::PlatformOs::Android => "android",
            _ => "unknown",
        };
        let wol_mac = detect_primary_lan_mac();
        if self.config.enable_mdns
            && let Some(mac) = wol_mac
        {
            info!(wol_mac = %prismlink_net::format_mac(mac), "Advertising primary LAN MAC for Wake-on-LAN via mDNS");
        }
        let mut mdns_guard = if self.config.enable_mdns {
            match MdnsDiscoveryProvider::advertise_host(
                host_id,
                &self.config.host_name,
                os_label,
                tcp_addr.port(),
                udp_addr.port(),
                wol_mac,
            ) {
                Ok(daemon) => Some(daemon),
                Err(e) => {
                    warn!(error = %e, "mDNS advertisement unavailable; continuing without mDNS");
                    None
                }
            }
        } else {
            None
        };

        let tls_cfg = build_tls13_server_config(&self.identity, PeerTrustPolicy::TofuOrAppAuth)?;
        let acceptor = TlsAcceptor::from(tls_cfg);
        let sessions: SessionRegistry = Arc::new(RwLock::new(HashMap::new()));
        let active_relay_addr: Arc<RwLock<Option<SocketAddr>>> = Arc::new(RwLock::new(None));
        let active_relay_tickets: RelayTicketMap = Arc::new(RwLock::new(HashMap::new()));
        let probe_host_info: Arc<RwLock<ProbeHostInfo>> = Arc::new(RwLock::new(ProbeHostInfo {
            host_id,
            tcp_port: tcp_addr.port(),
            platform_os: os_label.to_owned(),
            display_name: self.config.host_name.clone(),
        }));
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let spawn_udp_demux = |sock: Arc<UdpSocket>,
                               udp_sessions: SessionRegistry,
                               relay_addr_slot: Arc<RwLock<Option<SocketAddr>>>,
                               relay_tickets: RelayTicketMap,
                               probe_info_slot: Arc<RwLock<ProbeHostInfo>>,
                               mut stop_rx: watch::Receiver<bool>| {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 2048];
                let mut punch_window_start = Instant::now();
                let mut punch_count: u8 = 0;
                loop {
                    tokio::select! {
                        _ = stop_rx.changed() => break,
                        res = sock.recv_from(&mut buf) => {
                            let Ok((n, from)) = res else { continue };
                            let raw = &buf[..n];
                            // Handle `PLCH` 1-RTT UDP address-validation challenge from active Relay (C-2).
                            // Canonicalize IPv4-mapped IPv6 addresses so dual-stack `[::]` sockets match IPv4 relays.
                            if let Some((tid, dir_h2c, challenge_nonce)) = decode_relay_challenge(raw) {
                                let is_active_relay = relay_addr_slot
                                    .read()
                                    .unwrap()
                                    .is_some_and(|ra| {
                                        ra.port() == from.port()
                                            && ra.ip().to_canonical() == from.ip().to_canonical()
                                    });
                                let ticket_opt = if is_active_relay && dir_h2c {
                                    relay_tickets.read().unwrap().get(&tid).copied()
                                } else {
                                    None
                                };
                                if let Some(ticket) = ticket_opt {
                                    let resp = encode_relay_response(ticket, true, challenge_nonce);
                                    let _ = sock.send_to(&resp, from).await;
                                }
                                continue;
                            }
                            // Handle `prismlink-relay` hole-punch hint (`PLPK`) strictly from active Relay (H-5)
                            if raw.len() >= 19
                                && &raw[..4] == prismlink_net::relay_client::MAGIC_PUNCH_HINT
                            {
                                if relay_addr_slot.read().unwrap().is_some_and(|ra| {
                                        ra.port() == from.port()
                                            && ra.ip().to_canonical() == from.ip().to_canonical()
                                    })
                                    && let Some((client_udp, _)) =
                                        prismlink_net::relay_client::decode_udp_addr(&raw[12..])
                                    && client_udp.port() != 0
                                    && !client_udp.ip().is_unspecified()
                                    && !client_udp.ip().is_multicast()
                                    && (!client_udp.ip().is_loopback() || from.ip().is_loopback())
                                {
                                    if punch_window_start.elapsed() >= Duration::from_secs(10) {
                                        punch_window_start = Instant::now();
                                        punch_count = 0;
                                    }
                                    if punch_count < 10 {
                                        punch_count += 1;
                                        let punch = [0u8; 4];
                                        for _ in 0..3 {
                                            let _ = sock.send_to(&punch, client_udp).await;
                                        }
                                    }
                                }
                                continue;
                            }
                            // Unwrap zero-knowledge relayed UDP packet (`PLRY`) only from active Relay & ticket
                            let (pkt, relay_id) = if raw.len() >= 4
                                && &raw[..4] == prismlink_net::relay_client::MAGIC_RELAY_UDP
                            {
                                let Some((tid, dir_h2c, _tok, inner)) =
                                    unwrap_relay_udp_packet(raw)
                                else {
                                    continue;
                                };
                                let from_relay = relay_addr_slot.read().unwrap().is_some_and(|ra| {
                                    ra.port() == from.port()
                                        && ra.ip().to_canonical() == from.ip().to_canonical()
                                });
                                if !from_relay
                                    || dir_h2c
                                    || !relay_tickets.read().unwrap().contains_key(&tid)
                                {
                                    continue;
                                }
                                (inner, Some(tid))
                            } else {
                                (raw, None)
                            };
                            let Ok(outer) = OuterHeader::decode(pkt) else { continue };
                            match outer.pkt_type {
                                UdpPacketType::ProbePing => {
                                    let info = probe_info_slot.read().unwrap().clone();
                                    let _ = handle_probe_datagram_with_info(
                                        &sock,
                                        pkt,
                                        from,
                                        Some(&info),
                                    )
                                    .await;
                                }
                                UdpPacketType::EncryptedData
                                | UdpPacketType::EncryptedKeepalive
                                | UdpPacketType::PathChallenge
                                | UdpPacketType::PathResponse => {
                                    let tx = {
                                        udp_sessions.read().unwrap().get(&outer.session_id).cloned()
                                    };
                                    if let Some(tx) = tx {
                                        let _ = tx.try_send((Bytes::copy_from_slice(pkt), from, relay_id));
                                    }
                                }
                                UdpPacketType::ProbePong => {}
                            }
                        }
                    }
                }
            })
        };

        let (mut udp_demux_stop_tx, udp_demux_stop_rx) = watch::channel(false);
        let mut udp_demux_task = spawn_udp_demux(
            udp_sock_init,
            sessions.clone(),
            active_relay_addr.clone(),
            active_relay_tickets.clone(),
            probe_host_info.clone(),
            udp_demux_stop_rx,
        );

        let (effective_clipboard, daemon_clipboard_tracker) = if self.use_daemon_clipboard_bridge {
            let tracker = crate::daemon_clipboard::DaemonClipboardTracker::spawn();
            let bridge: Arc<dyn ClipboardBackend> = if let Some(ref eager) = self.clipboard {
                crate::daemon_clipboard::DaemonIpcClipboardBridge::new(
                    tracker.clone(),
                    Some(eager.clone()),
                )
            } else if let Some(ref factory) = self.lazy_clipboard_fallback {
                crate::daemon_clipboard::DaemonIpcClipboardBridge::new_lazy(
                    tracker.clone(),
                    factory.clone(),
                )
            } else {
                crate::daemon_clipboard::DaemonIpcClipboardBridge::new(tracker.clone(), None)
            };
            (Some(bridge), Some(tracker))
        } else {
            let clip = self
                .clipboard
                .clone()
                .or_else(|| self.lazy_clipboard_fallback.as_ref().map(|f| f()));
            (clip, None)
        };

        // Optionally spin up built-in sans-I/O `str0m` WebRTC gateway + embedded Vite UI
        let mut initial_webrtc_gw: Option<Arc<Str0mWebRtcGateway>> = None;
        let mut running_webrtc = None;
        if self.config.enable_webrtc_gateway && !self.webrtc.is_enabled() {
            let gw = Str0mWebRtcGateway::new(
                self.config.host_name.clone(),
                os_label,
                self.video_factory.clone(),
                self.input.clone(),
                if self.audio_enabled {
                    Some(self.audio.clone())
                } else {
                    None
                },
                effective_clipboard.clone(),
                self.pairing.clone(),
            )
            .with_gamepad(self.gamepad.clone())
            .with_privacy(self.privacy.clone())
            .with_virtual_camera(self.virtual_camera.clone());
            match gw
                .start_http_server(
                    self.config.web_bind_addr(),
                    self.config.web_tls_cert.as_deref(),
                    self.config.web_tls_key.as_deref(),
                )
                .await
            {
                Ok(started) => {
                    initial_webrtc_gw = Some(gw);
                    running_webrtc = Some(started);
                }
                Err(e) => {
                    warn!(error = %e, "Built-in str0m WebRTC portal failed to bind; continuing native-only");
                }
            }
        }
        let web_addr = running_webrtc.as_ref().map(|w| w.local_addr);
        let dynamic_webrtc_proxy = Arc::new(DynamicWebRtcProxy::new(initial_webrtc_gw.clone()));
        let webrtc_hook: Arc<dyn WebRtcGatewayHook> = if self.webrtc.is_enabled() {
            self.webrtc
        } else {
            dynamic_webrtc_proxy.clone()
        };

        let settings_path = self.config.settings_path.clone().unwrap_or_else(|| {
            if self.config.test_pattern {
                self.config.data_dir.join("host.toml")
            } else {
                default_host_settings_path()
            }
        });
        let session_file_path = self.config.admin_session_path.clone().unwrap_or_else(|| {
            if self.config.test_pattern {
                self.config.data_dir.join("admin_session.json")
            } else {
                default_admin_session_path()
            }
        });
        let mut persisted_settings = PersistedHostSettings::load_or_default(&settings_path)
            .ok()
            .flatten()
            .unwrap_or_else(|| PersistedHostSettings::from_host_config(&self.config));
        persisted_settings.host_name = self.config.host_name.clone();
        persisted_settings.bind_ip = self.config.bind_ip.to_string();
        persisted_settings.tcp_port = tcp_addr.port();
        persisted_settings.udp_port = udp_addr.port();
        persisted_settings.web_port = web_addr.map(|a| a.port()).unwrap_or(self.config.web_port);
        persisted_settings.enable_webrtc_gateway = self.config.enable_webrtc_gateway;
        persisted_settings.enable_mdns = self.config.enable_mdns;
        persisted_settings.require_pin_always = self.config.require_pin_always;

        // Apply persisted SW/HW encoder tuning immediately on startup
        self.video_factory
            .update_encoder_tuning(persisted_settings.sw_encoder_tuning());

        let initial_webrtc_gw_ref = initial_webrtc_gw.clone();
        let admin_state = build_admin_state(
            host_id,
            os_label,
            tcp_addr.port(),
            udp_addr.port(),
            self.config.bind_ip,
            self.config.authorized_clients_path(),
            settings_path,
            session_file_path.clone(),
            persisted_settings,
            self.pairing.clone(),
            self.video_factory.clone(),
            self.input.clone(),
            self.audio.clone(),
            self.audio_enabled,
            effective_clipboard.clone(),
            self.virtual_display.clone(),
            self.virtual_camera.clone(),
            self.health_checks.clone(),
            initial_webrtc_gw,
            running_webrtc,
            dynamic_webrtc_proxy,
            shutdown_tx.clone(),
        );
        crate::device_policy::watch(&admin_state);
        *admin_state.gamepad.write().unwrap() = Some(self.gamepad.clone());
        *admin_state.privacy.write().unwrap() = self.privacy.clone();
        if let Some(gw) = initial_webrtc_gw_ref {
            let weak_admin = Arc::downgrade(&admin_state);
            gw.set_admin_state(Arc::downgrade(&admin_state));
            gw.set_settings_provider(Arc::new(move || {
                weak_admin
                    .upgrade()
                    .map(|s| s.settings.read().unwrap().clone())
                    .unwrap_or_default()
            }));
        }
        let (rebind_tx, mut rebind_rx) = mpsc::unbounded_channel::<NetworkRebindRequest>();
        *admin_state.rebind_net_tx.write().unwrap() = Some(rebind_tx);
        let admin_handle = HostAdminHandle::new(admin_state.clone());

        let admin_addr = if self.config.enable_admin_http {
            match start_admin_http_server(
                self.config.admin_bind_addr(),
                session_file_path,
                admin_handle.clone(),
            )
            .await
            {
                Ok(srv) => {
                    let addr = srv.local_addr;
                    *admin_state.admin_server_slot.lock().await = Some(srv);
                    Some(addr)
                }
                Err(e) => {
                    warn!(error = %e, "Local /admin HTTP console failed to bind; continuing without /admin");
                    None
                }
            }
        } else {
            None
        };

        let shared = Arc::new(ServerShared {
            config: self.config,
            identity: self.identity,
            platform_os: self.platform_os,
            video_factory: self.video_factory,
            input: self.input,
            audio: self.audio,
            audio_enabled: self.audio_enabled,
            gamepad: self.gamepad,
            clipboard: effective_clipboard,
            daemon_clipboard_tracker,
            virtual_display: self.virtual_display,
            virtual_camera: self.virtual_camera,
            privacy: self.privacy,
            session_unlocker: self.session_unlocker,
            health_checks: self.health_checks,
            webrtc: webrtc_hook,
            pairing: self.pairing.clone(),
            admin_state,
            udp_sock: udp_sock_slot,
            sessions,
            live_resumes: Mutex::default(),
            consumed_resumes: Mutex::default(),
            active_relay_addr,
            active_relay_tickets,
            active_session_sem: Arc::new(Semaphore::new(16)),
            tailscale_api: TailscaleLocalApi::default(),
            media_hub: Arc::new(SharedMediaHub::new()),
        });

        let pairing_ret = self.pairing.clone();
        let accept_shutdown_tx = shutdown_tx.clone();
        let preauth_sem = Arc::new(Semaphore::new(32));

        // Optional background `prismlink-relay` registrar (hot-reacts to `relay_server` / `relay_key` in host.toml)
        let relay_task = spawn_host_relay_registrar(
            shared.clone(),
            acceptor.clone(),
            preauth_sem.clone(),
            os_label.to_owned(),
            accept_shutdown_tx.subscribe(),
        );

        let join = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        let _ = udp_demux_stop_tx.send(true);
                        udp_demux_task.abort();
                        relay_task.abort();
                        shared.admin_state.vmic_mixer.stop_all();
                        if let Some(m) = mdns_guard.take() {
                            m.shutdown();
                        }
                        break;
                    }
                    Some(req) = rebind_rx.recv() => {
                        // Guardrail #1: Live TCP/UDP/mDNS port rebind with atomic rollback on bind failure!
                        let old_tcp_addr = tcp_listener.local_addr().ok();
                        let old_udp_sock = shared.udp_sock.read().unwrap().clone();
                        let old_udp_addr = old_udp_sock.local_addr().ok();
                        let new_tcp_addr = SocketAddr::new(req.bind_ip, req.tcp_port);
                        let new_udp_addr = SocketAddr::new(req.bind_ip, req.udp_port);

                        let need_tcp = old_tcp_addr != Some(new_tcp_addr);
                        let need_udp = old_udp_addr != Some(new_udp_addr);

                        let mut res: Result<(u16, u16), HostError> = Ok((
                            old_tcp_addr.map(|a| a.port()).unwrap_or(req.tcp_port),
                            old_udp_addr.map(|a| a.port()).unwrap_or(req.udp_port),
                        ));

                        if need_tcp {
                            // Bind new TCP listener (or release old first if swapping same IP/port)
                            match TcpListener::bind(new_tcp_addr).await {
                                Ok(new_l) => {
                                    tcp_listener = new_l;
                                }
                                Err(e) => {
                                    res = Err(HostError::Config(format!(
                                        "port conflict binding TCP {new_tcp_addr}: {e}"
                                    )));
                                }
                            }
                        }

                        if res.is_ok() && need_udp {
                            match bind_tuned_udp_socket(new_udp_addr, RECOMMENDED_UDP_BUF_BYTES) {
                                Ok((new_u, _)) => {
                                    let new_u = Arc::new(new_u);
                                    let _ = udp_demux_stop_tx.send(true);
                                    udp_demux_task.abort();
                                    let (new_stop_tx, new_stop_rx) = watch::channel(false);
                                    udp_demux_stop_tx = new_stop_tx;
                                    udp_demux_task = spawn_udp_demux(
                                        new_u.clone(),
                                        shared.sessions.clone(),
                                        shared.active_relay_addr.clone(),
                                        shared.active_relay_tickets.clone(),
                                        probe_host_info.clone(),
                                        new_stop_rx,
                                    );
                                    *shared.udp_sock.write().unwrap() = new_u;
                                }
                                Err(e) => {
                                    // Roll back TCP listener if UDP bind failed!
                                    if need_tcp && let Some(prev_tcp) = old_tcp_addr
                                        && let Ok(restored) = TcpListener::bind(prev_tcp).await
                                    {
                                        tcp_listener = restored;
                                    }
                                    res = Err(HostError::Config(format!(
                                        "port conflict binding UDP {new_udp_addr}: {e}"
                                    )));
                                }
                            }
                        }

                        if res.is_ok() {
                            let actual_tcp = tcp_listener
                                .local_addr()
                                .map(|a| a.port())
                                .unwrap_or(req.tcp_port);
                            {
                                let mut pi = probe_host_info.write().unwrap();
                                pi.tcp_port = actual_tcp;
                                pi.display_name = req.host_name.clone();
                            }
                            let actual_udp = shared
                                .udp_sock
                                .read()
                                .unwrap()
                                .local_addr()
                                .map(|a| a.port())
                                .unwrap_or(req.udp_port);

                            // Refresh mDNS advertisement with updated ports & host name
                            if let Some(old_m) = mdns_guard.take() {
                                old_m.shutdown();
                            }
                            if req.enable_mdns {
                                match MdnsDiscoveryProvider::advertise_host(
                                    host_id,
                                    &req.host_name,
                                    os_label,
                                    actual_tcp,
                                    actual_udp,
                                    wol_mac,
                                ) {
                                    Ok(d) => mdns_guard = Some(d),
                                    Err(e) => warn!(error = %e, "mDNS re-advertise failed"),
                                }
                            }
                            info!(
                                bind_ip = %req.bind_ip,
                                tcp_port = actual_tcp,
                                udp_port = actual_udp,
                                mdns = req.enable_mdns,
                                "HostServer live port & mDNS rebind completed"
                            );
                            res = Ok((actual_tcp, actual_udp));
                        }
                        let _ = req.reply.send(res);
                    }
                    accept_res = tcp_listener.accept() => {
                        match accept_res {
                            Ok((stream, peer_addr)) => {
                                let Ok(preauth_permit) = preauth_sem.clone().try_acquire_owned() else {
                                    warn!(%peer_addr, "dropping TCP connection: pre-auth handshake limit reached");
                                    drop(stream);
                                    continue;
                                };
                                let _ = stream.set_nodelay(true);
                                let acceptor = acceptor.clone();
                                let shared = shared.clone();
                                let conn_shutdown = accept_shutdown_tx.subscribe();
                                tokio::spawn(async move {
                                    if let Err(e) = handle_client_connection(
                                        stream,
                                        peer_addr,
                                        acceptor,
                                        shared,
                                        conn_shutdown,
                                        preauth_permit,
                                        None,
                                    ).await {
                                        let msg = e.to_string();
                                        if msg.contains("tls handshake eof") {
                                            debug!(%peer_addr, error = %e, "probe connection closed before TLS handshake");
                                        } else {
                                            warn!(%peer_addr, error = %e, "client session terminated");
                                        }
                                    }
                                });
                            }
                            Err(e) => {
                                warn!(error = %e, "TCP accept error");
                            }
                        }
                    }
                }
            }
        });

        Ok(RunningHostServer {
            host_id,
            tcp_addr,
            udp_addr,
            web_addr,
            admin_addr,
            pairing: pairing_ret,
            admin_handle,
            shutdown_tx,
            join,
        })
    }
}

type RelayTicketMap = Arc<RwLock<HashMap<u64, RelayUdpTicket>>>;

struct ServerShared {
    config: HostConfig,
    identity: IdentityKeypair,
    platform_os: proto::PlatformOs,
    video_factory: Arc<dyn VideoPipelineFactory>,
    input: Arc<dyn InputInjector>,
    audio: Arc<dyn AudioBackend>,
    audio_enabled: bool,
    gamepad: Arc<dyn GamepadInjector>,
    clipboard: Option<Arc<dyn ClipboardBackend>>,
    daemon_clipboard_tracker: Option<Arc<crate::daemon_clipboard::DaemonClipboardTracker>>,
    virtual_display: Arc<dyn VirtualDisplayBackend>,
    virtual_camera: Arc<dyn VirtualCameraBackend>,
    privacy: Arc<dyn PrivacyModeBackend>,
    session_unlocker: Arc<dyn SessionUnlocker>,
    health_checks: Vec<PlatformHealthItem>,
    webrtc: Arc<dyn WebRtcGatewayHook>,
    pairing: Arc<Mutex<PairingManager>>,
    admin_state: Arc<HostAdminState>,
    udp_sock: Arc<RwLock<Arc<UdpSocket>>>,
    sessions: SessionRegistry,
    live_resumes: Mutex<HashMap<u64, LiveResume>>,
    // Only session IDs and deadlines survive consumption, never credentials.
    consumed_resumes: Mutex<HashMap<u64, Instant>>,
    active_relay_addr: Arc<RwLock<Option<SocketAddr>>>,
    active_relay_tickets: RelayTicketMap,
    active_session_sem: Arc<Semaphore>,
    tailscale_api: TailscaleLocalApi,
    media_hub: Arc<SharedMediaHub>,
}

fn spawn_host_relay_registrar(
    shared: Arc<ServerShared>,
    acceptor: TlsAcceptor,
    preauth_sem: Arc<Semaphore>,
    os_label: String,
    mut shutdown_rx: watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    use tokio::io::AsyncWriteExt;

    tokio::spawn(async move {
        let host_id = shared.identity.node_id();
        let host_id_str = host_id.to_string();
        let pubkey_hex = encode_hex(&shared.identity.public_key_bytes());
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            let (relay_spec, relay_key, host_name, tcp_port, udp_port) = {
                let s = shared.admin_state.settings.read().unwrap();
                (
                    s.relay_server.clone(),
                    s.relay_key.clone(),
                    s.host_name.clone(),
                    *shared.admin_state.tcp_port.read().unwrap(),
                    *shared.admin_state.udp_port.read().unwrap(),
                )
            };
            let Some(spec) = relay_spec.filter(|s| !s.trim().is_empty()) else {
                *shared.active_relay_addr.write().unwrap() = None;
                tokio::select! {
                    _ = shutdown_rx.changed() => break,
                    _ = tokio::time::sleep(Duration::from_secs(2)) => continue,
                }
            };
            let Ok(relay_addr) = resolve_relay_addr(&spec).await else {
                *shared.active_relay_addr.write().unwrap() = None;
                tokio::select! {
                    _ = shutdown_rx.changed() => break,
                    _ = tokio::time::sleep(Duration::from_secs(5)) => continue,
                }
            };
            *shared.active_relay_addr.write().unwrap() = Some(relay_addr);

            // Fire-and-forget Ed25519-signed UDP `PLRG` keepalive on our shared UDP socket
            let udp_sock = shared.udp_sock.read().unwrap().clone();
            let _ = send_host_udp_keepalive(
                relay_addr,
                relay_key.as_deref(),
                &shared.identity,
                &udp_sock,
            )
            .await;
            let pub_udp: Option<SocketAddr> = None;

            let Ok(Ok(mut ctrl_stream)) =
                tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(relay_addr)).await
            else {
                tokio::select! {
                    _ = shutdown_rx.changed() => break,
                    _ = tokio::time::sleep(Duration::from_secs(3)) => continue,
                }
            };
            let _ = ctrl_stream.set_nodelay(true);
            let ts = unix_now_secs();
            let mut nonce_raw = [0u8; 8];
            rand::rngs::OsRng.fill_bytes(&mut nonce_raw);
            let nonce_hex = encode_hex(&nonce_raw);
            let local_addrs: Vec<String> = Vec::new();
            let reg_digest = relay_register_canonical_digest(
                &host_id_str,
                &host_name,
                &os_label,
                tcp_port,
                udp_port,
                &local_addrs,
                None,
                ts,
                &nonce_hex,
            );
            let ed25519_sig_hex = encode_hex(&shared.identity.sign(&reg_digest));
            let reg_scope = format!("{host_id_str}:{nonce_hex}:{}", encode_hex(&reg_digest));
            let sig_hex = relay_key
                .as_deref()
                .filter(|k| !k.is_empty())
                .map(|k| compute_relay_hmac_hex(k, "register_host", &reg_scope, ts));
            let reg_line = serde_json::json!({
                "op": "register_host",
                "host_id": host_id_str,
                "host_name": host_name,
                "platform_os": os_label,
                "tcp_port": tcp_port,
                "udp_port": udp_port,
                "local_addrs": local_addrs,
                "public_udp_addr": pub_udp.map(|a| a.to_string()),
                "ts": ts,
                "nonce_hex": nonce_hex,
                "pubkey_hex": pubkey_hex,
                "ed25519_sig_hex": ed25519_sig_hex,
                "sig_hex": sig_hex,
            })
            .to_string();
            if ctrl_stream
                .write_all(format!("{reg_line}\n").as_bytes())
                .await
                .is_err()
            {
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            let (mut rh, mut wh) = ctrl_stream.into_split();
            let Ok(Ok(line)) =
                tokio::time::timeout(Duration::from_secs(5), read_line_unbuffered(&mut rh, 8192))
                    .await
            else {
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            };
            if line.is_empty() || !line.contains("\"registered\"") {
                warn!(relay = %relay_addr, resp = %line.trim(), "prismlink-relay rejected host registration");
                tokio::time::sleep(Duration::from_secs(5)).await;
                continue;
            }
            info!(relay = %relay_addr, %host_id, "Registered Host with prismlink-relay");

            let mut ka_tick = tokio::time::interval(Duration::from_secs(20));
            ka_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut relay_line_reader = LineReader::new(rh, 8192);
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => return,
                    _ = ka_tick.tick() => {
                        let cur_spec = shared.admin_state.settings.read().unwrap().relay_server.clone();
                        if cur_spec.as_deref() != Some(spec.as_str()) {
                            break;
                        }
                        if wh.write_all(b"{\"op\":\"ping\"}\n").await.is_err() {
                            break;
                        }
                        let us = shared.udp_sock.read().unwrap().clone();
                        let _ = send_host_udp_keepalive(
                            relay_addr,
                            relay_key.as_deref(),
                            &shared.identity,
                            &us,
                        )
                        .await;
                    }
                    read_res = relay_line_reader.next_line() => {
                        let Ok(line) = read_res else { break };
                        if line.is_empty() {
                            break;
                        }
                        let Ok(val) = serde_json::from_str::<serde_json::Value>(line.trim()) else {
                            continue;
                        };
                        if val.get("op").and_then(|v| v.as_str()) == Some("incoming_tunnel")
                            && let Some(ticket_id) = val.get("ticket_id").and_then(|v| v.as_u64())
                            && let Some(host_tok) = val
                                .get("host_udp_token")
                                .and_then(|v| v.as_str())
                                .and_then(decode_hex::<16>)
                        {
                            let Ok(permit) = preauth_sem.clone().try_acquire_owned() else {
                                warn!("Dropping relayed connection: pre-auth semaphore saturated");
                                continue;
                            };
                            let acc_c = acceptor.clone();
                            let sh_c = shared.clone();
                            let key_c = relay_key.clone();
                            let sd_c = shutdown_rx.clone();
                            let relayed_client_ip = val
                                .get("client_ip")
                                .and_then(|v| v.as_str())
                                .and_then(|s| s.parse::<std::net::IpAddr>().ok());
                            let relay_ticket = RelayUdpTicket {
                                ticket_id,
                                udp_token: host_tok,
                            };
                            tokio::spawn(async move {
                                let Ok(mut data_stream) = TcpStream::connect(relay_addr).await else {
                                    return;
                                };
                                let _ = data_stream.set_nodelay(true);
                                let ts2 = unix_now_secs();
                                let mut n2_raw = [0u8; 8];
                                rand::rngs::OsRng.fill_bytes(&mut n2_raw);
                                let nonce2 = encode_hex(&n2_raw);
                                let accept_digest = relay_accept_tunnel_signing_bytes(
                                    &sh_c.identity.node_id(),
                                    ticket_id,
                                    ts2,
                                    &nonce2,
                                );
                                let ed25519_sig2 = encode_hex(&sh_c.identity.sign(&accept_digest));
                                let sig2 = key_c
                                    .as_deref()
                                    .filter(|k| !k.is_empty())
                                    .map(|k| {
                                        compute_relay_hmac_hex(
                                            k,
                                            "accept_tunnel",
                                            &format!("{ticket_id}:{nonce2}"),
                                            ts2,
                                        )
                                    });
                                let acc_json = serde_json::json!({
                                    "op": "accept_tunnel",
                                    "ticket_id": ticket_id,
                                    "ts": ts2,
                                    "nonce_hex": nonce2,
                                    "ed25519_sig_hex": ed25519_sig2,
                                    "sig_hex": sig2,
                                })
                                .to_string();
                                if data_stream.write_all(format!("{acc_json}\n").as_bytes()).await.is_err() {
                                    return;
                                }
                                let ready_res = tokio::time::timeout(
                                    Duration::from_secs(5),
                                    read_line_unbuffered(&mut data_stream, 4096),
                                )
                                .await;
                                if ready_res
                                    .ok()
                                    .and_then(Result::ok)
                                    .is_none_or(|r| !r.contains("tunnel_ready"))
                                {
                                    return;
                                }
                                if let Err(e) = handle_client_connection(
                                    data_stream,
                                    relay_addr,
                                    acc_c,
                                    sh_c,
                                    sd_c,
                                    permit,
                                    Some((relay_addr, relay_ticket, relayed_client_ip)),
                                )
                                .await
                                {
                                    warn!(%relay_addr, ticket_id, error = %e, "relayed client session terminated");
                                }
                            });
                        }
                    }
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    })
}

// Keep credentials out of the admin session list and its debug output.
struct LiveResume {
    client: NodeId,
    token: [u8; 32],
    retire: watch::Sender<()>,
}

fn matches_resume_token(expected: &[u8; 32], supplied: &[u8]) -> bool {
    supplied.len() == expected.len()
        && expected
            .iter()
            .zip(supplied)
            .fold(0u8, |diff, (a, b)| diff | (a ^ b))
            == 0
}

impl ServerShared {
    // The client can lose TCP before the Host sees EOF. Only the authenticated
    // owner can ask the old task to retire. Wait for normal teardown, including
    // permission capture and input release, before consuming its resume entry.
    async fn retire_live_session(
        &self,
        id: u64,
        client: NodeId,
        token: &[u8],
    ) -> Result<bool, HostError> {
        let retire = {
            let live = self.live_resumes.lock().unwrap();
            let Some(previous) = live.get(&id) else {
                return Ok(false);
            };
            if previous.client != client || !matches_resume_token(&previous.token, token) {
                return Err(HostError::PermissionDenied(
                    "session resume rejected".into(),
                ));
            }
            previous.retire.clone()
        };
        let _ = retire.send(());
        tokio::time::timeout(Duration::from_secs(3), retire.closed())
            .await
            .map_err(|_| HostError::Io(std::io::ErrorKind::TimedOut.into()))?;
        Ok(true)
    }

    fn current_udp_port(&self) -> u16 {
        *self.admin_state.udp_port.read().unwrap()
    }
}

const PREAUTH_MAX_FRAME_BYTES: usize = 64 * 1024;
const PREAUTH_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONCURRENT_INCOMING_FILES: usize = 4;
const MAX_VIRTUAL_DISPLAYS_PER_SESSION: usize = 2;
const MAX_CONCURRENT_VIDEO_STREAMS: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PeerUdpDest {
    addr: SocketAddr,
    relay_ticket: Option<RelayUdpTicket>,
}

struct RelayTicketGuard {
    tickets: RelayTicketMap,
    ticket_id: u64,
}

impl Drop for RelayTicketGuard {
    fn drop(&mut self) {
        self.tickets.write().unwrap().remove(&self.ticket_id);
    }
}

async fn handle_client_connection(
    tcp: TcpStream,
    peer_addr: SocketAddr,
    acceptor: TlsAcceptor,
    shared: Arc<ServerShared>,
    mut shutdown_rx: watch::Receiver<bool>,
    preauth_permit: tokio::sync::OwnedSemaphorePermit,
    relay_tunnel: Option<(SocketAddr, RelayUdpTicket, Option<std::net::IpAddr>)>,
) -> Result<(), HostError> {
    let preauth_deadline = tokio::time::Instant::now() + PREAUTH_HANDSHAKE_TIMEOUT;
    let tls = tokio::time::timeout_at(preauth_deadline, acceptor.accept(tcp))
        .await
        .map_err(|_| {
            HostError::Net(prismlink_net::NetError::Tls(
                "TLS 1.3 handshake timed out".into(),
            ))
        })?
        .map_err(|e| HostError::Net(prismlink_net::NetError::Tls(e.to_string())))?;

    let (client_pubkey, client_node_id, secrets, tls_ekm) = {
        let (_io, conn) = tls.get_ref();
        let certs = conn.peer_certificates().ok_or_else(|| {
            HostError::Net(prismlink_net::NetError::Certificate(
                "missing client Ed25519 certificate".into(),
            ))
        })?;
        let (pubkey, node_id) = extract_peer_ed25519_identity(&certs[0])?;
        let secrets = export_udp_session_secrets(conn)?;
        let tls_ekm = export_pake_channel_binding(conn)?;
        (pubkey, node_id, secrets, tls_ekm)
    };

    let (mut tcp_rx, tcp_tx_raw) = tokio::io::split(tls);
    let tcp_tx = Arc::new(AsyncMutex::new(tcp_tx_raw));

    // Read Protobuf ClientHello on ChannelId::ControlSignaling with strict 64 KiB pre-auth cap + deadline (C-1)
    let hello_frame = tokio::time::timeout_at(
        preauth_deadline,
        read_tcp_mux_frame_limited(&mut tcp_rx, PREAUTH_MAX_FRAME_BYTES),
    )
    .await
    .map_err(|_| HostError::Config("pre-auth ClientHello timed out".into()))??;
    if hello_frame.channel != ChannelId::ControlSignaling {
        return Err(HostError::Config(
            "first TCP frame must be ControlSignaling".into(),
        ));
    }
    let client_hello = ClientHello::decode(hello_frame.payload.as_ref())
        .map_err(prismlink_protocol::ProtocolError::from)?;

    // Tailscale LocalAPI WhoIs lookup ONLY for direct Tailscale sockets when enabled — NEVER relayed sockets (C-3)
    let tailscale_discovery_enabled = shared
        .admin_state
        .settings
        .read()
        .unwrap()
        .enable_tailscale_discovery;
    let (peer_whois, host_ts_uid, host_is_tagged) = if tailscale_discovery_enabled
        && relay_tunnel.is_none()
        && prismlink_net::prober::is_tailscale_cgnat_ip(peer_addr.ip())
    {
        let whois = shared.tailscale_api.whois(peer_addr).await.ok();
        let status = shared.tailscale_api.status().await.ok();
        let host_uid = status.as_ref().map(|s| s.self_user_id);
        let is_tagged = status.as_ref().is_some_and(|s| s.self_is_tagged);
        (whois, host_uid, is_tagged)
    } else {
        (None, None, false)
    };

    // Isolate auth rate-limit buckets per authenticated Ed25519 NodeId for relayed peers (C-3)
    // while ALSO enforcing the relay-reported client source IP + global password failure window (H-4).
    let auth_rate_bucket_ip: std::net::IpAddr = if relay_tunnel.is_some() {
        let mut b = [0u8; 16];
        b[0] = 0xfd;
        b[1] = 0x70;
        b[2..16].copy_from_slice(&client_node_id.as_bytes()[..14]);
        std::net::IpAddr::V6(std::net::Ipv6Addr::from(b))
    } else {
        peer_addr.ip()
    };
    let relayed_client_ip: Option<std::net::IpAddr> =
        relay_tunnel.and_then(|(_, _, client_ip)| client_ip);

    let mut legacy_plaintext_pin_rejected = false;
    let mut pake_client_msg: Option<Bytes> = None;
    let claim = match client_hello.auth.and_then(|a| a.method) {
        Some(client_auth_claim::Method::PairingPin(_)) => {
            legacy_plaintext_pin_rejected = true;
            AuthClaim::AlreadyPaired
        }
        Some(client_auth_claim::Method::PakeClientMsg(msg)) => {
            pake_client_msg = Some(msg);
            AuthClaim::AlreadyPaired
        }
        Some(client_auth_claim::Method::TailscaleWhois(true)) => AuthClaim::TailscaleWhoIs,
        Some(client_auth_claim::Method::UnattendedPassword(pw)) => {
            AuthClaim::UnattendedPassword(pw)
        }
        _ => AuthClaim::AlreadyPaired,
    };

    let replacing_live = client_hello.resume_session_id != 0
        && shared
            .retire_live_session(
                client_hello.resume_session_id,
                client_node_id,
                &client_hello.resume_token,
            )
            .await?;

    let (persist_ts_whois, stored_pw_hash, require_approval, skip_approval_for_paired) = {
        let s = shared.admin_state.settings.read().unwrap();
        (
            s.persist_tailscale_whois_trust,
            s.unattended_password_hash.clone(),
            s.require_session_approval,
            s.skip_approval_for_paired,
        )
    };
    // Optional seamless 30-second session resume token verification preserving original trust & permissions (C-1)
    let mut resume_only = replacing_live;
    shared.pairing.lock().unwrap().sync_clients()?;
    let trusted_peer = shared
        .admin_state
        .collaboration_trusted(&client_node_id, &client_pubkey)?;
    let policy_stamp = shared
        .admin_state
        .device_policy_path
        .as_deref()
        .and_then(prismlink_plugin_core::acl::file_change_stamp);
    let device_revoked = if let Some(path) = &shared.admin_state.device_policy_path {
        prismlink_plugin_core::DeviceTrustStore::load_from_path(path)
            .map_err(|e| HostError::Config(e.to_string()))?
            .get(&client_node_id)
            .is_some_and(|r| r.revoked)
    } else {
        false
    };
    let resumed_entry = if client_hello.resume_session_id != 0 {
        let matched = {
            let mut reg = shared.admin_state.resumable_sessions.lock().unwrap();
            let now = Instant::now();
            reg.retain(|_, e| e.expires_at > now);
            // Serialize lookup, consumption and the retry marker under the
            // resume registry lock. A second hello can arrive just after the
            // old task has disappeared, even before the first HostHello.
            let id = client_hello.resume_session_id;
            let mut used = shared.consumed_resumes.lock().unwrap();
            used.retain(|_, expires| *expires > now);
            resume_only |= used.contains_key(&id) || reg.contains_key(&id);
            if let Some(entry) = reg.get(&id)
                && entry.client_node_id == client_node_id
                && matches_resume_token(&entry.resume_token, &client_hello.resume_token)
                && !used.contains_key(&id)
                && used.len() < 1024
            {
                used.insert(id, now + Duration::from_secs(30));
                reg.remove(&id)
            } else {
                None
            }
        };
        if let Some(entry) = matched {
            let still_authorized = match entry.via {
                TrustSource::PairingPin | TrustSource::PreProvisioned => {
                    trusted_peer
                        || shared
                            .pairing
                            .lock()
                            .unwrap()
                            .trust_store()
                            .is_authorized(&client_node_id, &client_pubkey)
                }
                TrustSource::UnattendedPassword => stored_pw_hash.is_some(),
                TrustSource::TailscaleWhoIs => {
                    let in_store = shared
                        .pairing
                        .lock()
                        .unwrap()
                        .trust_store()
                        .is_authorized(&client_node_id, &client_pubkey);
                    in_store
                        || (relay_tunnel.is_none()
                            && !shared.pairing.lock().unwrap().require_pin_always()
                            && !host_is_tagged
                            && matches!(
                                (&peer_whois, host_ts_uid),
                                (Some(w), Some(huid))
                                    if !w.is_shared_in
                                        && !w.is_tagged
                                        && w.user_id != 0
                                        && w.user_id == huid
                            ))
                }
            };
            if still_authorized {
                info!(
                    %client_node_id,
                    old_session_id = format_args!("0x{:016x}", client_hello.resume_session_id),
                    via = ?entry.via,
                    view_only = entry.permissions.view_only,
                    "Accepted seamless 30s session resume token"
                );
                Some(entry)
            } else {
                warn!(%client_node_id, "Rejected stale 30s session resume token after trust revocation");
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    let resumed_perms = resumed_entry.as_ref().map(|e| e.permissions);

    let mut newly_paired_in_trust_store = false;
    let repair_stamp = policy_stamp.filter(|_| device_revoked);
    // A tombstone denies passwords, prior credentials and resume tokens. Only an
    // explicit new PAKE PIN followed by a new operator decision can replace it.
    let explicit_pin = pake_client_msg.is_some() && client_hello.resume_session_id == 0;
    let mut auth_decision = if legacy_plaintext_pin_rejected {
        AuthDecision::Rejected(
            "[ERR_PROTOCOL_UPGRADE_REQUIRED] plaintext PIN pairing is disabled; please upgrade both devices to PAKE pairing".into(),
        )
    } else if device_revoked && (!explicit_pin || repair_stamp.is_none()) {
        AuthDecision::PinRequired
    } else if explicit_pin {
        let client_msg = pake_client_msg.as_ref().unwrap();
        let begin_res = shared.pairing.lock().unwrap().begin_native_pake(
            Instant::now(),
            auth_rate_bucket_ip,
            relayed_client_ip,
        );
        match begin_res {
            Err(dec) => dec,
            Ok(active_pin) => match PrismPakeSession::respond_server(
                &active_pin,
                &tls_ekm,
                client_msg,
                &client_pubkey,
                &shared.identity.public_key_bytes(),
            ) {
                Err(_) => shared.pairing.lock().unwrap().fail_native_pake(
                    Instant::now(),
                    auth_rate_bucket_ip,
                    relayed_client_ip,
                ),
                Ok(challenge) => {
                    let host_name_pake = shared
                        .admin_state
                        .settings
                        .read()
                        .unwrap()
                        .host_name
                        .clone();
                    let challenge_hello = HostHello {
                        protocol_version: u32::from(PROTOCOL_VERSION),
                        host_id: Bytes::copy_from_slice(shared.identity.node_id().as_bytes()),
                        host_name: host_name_pake,
                        platform: shared.platform_os as i32,
                        host_ed25519_pubkey: Bytes::copy_from_slice(
                            &shared.identity.public_key_bytes(),
                        ),
                        auth_status: AuthStatus::PakeChallenge as i32,
                        auth_message: String::new(),
                        session: None,
                        pairing_pin_verified: false,
                        unattended_password_accepted: !device_revoked && stored_pw_hash.is_some(),
                        resume_token: Bytes::new(),
                        pake_server_msg: Bytes::copy_from_slice(&challenge.server_msg),
                        pake_server_confirm: Bytes::copy_from_slice(&challenge.server_confirm),
                    };
                    {
                        let mut w = tcp_tx.lock().await;
                        write_tcp_mux_frame(
                            &mut *w,
                            &TcpMuxFrame::new(
                                ChannelId::ControlSignaling,
                                Bytes::from(challenge_hello.encode_to_vec()),
                            ),
                        )
                        .await?;
                    }
                    let confirm_ok = match tokio::time::timeout_at(
                        preauth_deadline,
                        read_tcp_mux_frame_limited(&mut tcp_rx, PREAUTH_MAX_FRAME_BYTES),
                    )
                    .await
                    {
                        Ok(Ok(frame)) if frame.channel == ChannelId::ControlSignaling => {
                            PakeConfirm::decode(frame.payload.as_ref())
                                .ok()
                                .is_some_and(|c| {
                                    challenge.verify_client_confirm(&c.client_confirm).is_ok()
                                })
                        }
                        _ => false,
                    };
                    if confirm_ok {
                        let mut mgr = shared.pairing.lock().unwrap();
                        let already_trusted = device_revoked
                            || trusted_peer
                            || mgr
                                .trust_store()
                                .is_authorized(&client_node_id, &client_pubkey);
                        let persist_trust = !already_trusted;
                        let dec = mgr.complete_native_pake(
                            Instant::now(),
                            auth_rate_bucket_ip,
                            relayed_client_ip,
                            &active_pin,
                            &client_pubkey,
                            &client_hello.client_name,
                            persist_trust,
                        );
                        newly_paired_in_trust_store = persist_trust
                            && matches!(
                                dec,
                                AuthDecision::Accepted {
                                    newly_paired: true,
                                    ..
                                }
                            );
                        dec
                    } else {
                        shared.pairing.lock().unwrap().fail_native_pake(
                            Instant::now(),
                            auth_rate_bucket_ip,
                            relayed_client_ip,
                        )
                    }
                }
            },
        }
    } else if let Some(ref entry) = resumed_entry {
        let already_paired = trusted_peer
            || shared
                .pairing
                .lock()
                .unwrap()
                .trust_store()
                .is_authorized(&client_node_id, &client_pubkey);
        AuthDecision::Accepted {
            newly_paired: false,
            already_paired,
            via: entry.via,
        }
    } else if resume_only {
        // An admin kick, trust revocation or a concurrent reconnect can
        // invalidate the entry while retiring the previous connection.
        // Return the usual pairing prompt without accepting a fresh login.
        AuthDecision::PinRequired
    } else if trusted_peer {
        // Same as authorized_clients: require_pin_always disables implicit
        // Tailscale trust, not a prior explicit pairing with the same public key.
        AuthDecision::Accepted {
            newly_paired: false,
            already_paired: true,
            via: TrustSource::PreProvisioned,
        }
    } else {
        let mut mgr = shared.pairing.lock().unwrap();
        let decision = mgr.evaluate_client_with_policy_and_secondary_ip(
            Instant::now(),
            auth_rate_bucket_ip,
            relayed_client_ip,
            &client_pubkey,
            &client_hello.client_name,
            &claim,
            peer_whois.as_ref(),
            host_ts_uid,
            host_is_tagged,
            persist_ts_whois,
        );
        newly_paired_in_trust_store = matches!(
            decision,
            AuthDecision::Accepted {
                newly_paired: true,
                ..
            }
        );
        decision
    };

    // Optional Argon2id fixed unattended password verification with anti-TOCTOU pre-reservation,
    // bounded Argon2id concurrency semaphore (H-6), single-strike timeout rollback (H-1), and
    // dual-bucket (Ed25519 + relay client_ip) + host-wide password rate limiting (H-4).
    if !device_revoked
        && !resume_only
        && !matches!(auth_decision, AuthDecision::Accepted { .. })
        && let AuthClaim::UnattendedPassword(submitted_pw) = &claim
    {
        let reserved = {
            let mut mgr = shared.pairing.lock().unwrap();
            let now = Instant::now();
            if let Some(retry_after_secs) =
                mgr.check_password_rate_limit(auth_rate_bucket_ip, relayed_client_ip, now)
            {
                Err(AuthDecision::RateLimited { retry_after_secs })
            } else if stored_pw_hash.is_some() {
                mgr.reserve_password_attempt(auth_rate_bucket_ip, relayed_client_ip, now);
                Ok(())
            } else {
                mgr.reserve_password_attempt(auth_rate_bucket_ip, relayed_client_ip, now);
                Err(AuthDecision::Rejected(
                    "unattended password not configured".into(),
                ))
            }
        };
        match reserved {
            Err(dec) => {
                auth_decision = dec;
            }
            Ok(()) => {
                let phc_hash = stored_pw_hash.clone().unwrap();
                match tokio::time::timeout(
                    Duration::from_secs(2),
                    shared.admin_state.argon2_sem.clone().acquire_owned(),
                )
                .await
                {
                    Ok(Ok(_argon2_permit)) => {
                        let pw_owned = submitted_pw.clone();
                        let verified = tokio::task::spawn_blocking(move || {
                            verify_unattended_password_hash(&pw_owned, &phc_hash)
                        })
                        .await
                        .unwrap_or(false);
                        if verified {
                            shared
                                .pairing
                                .lock()
                                .unwrap()
                                .record_password_success(auth_rate_bucket_ip, relayed_client_ip);
                            auth_decision = AuthDecision::Accepted {
                                newly_paired: false,
                                already_paired: false,
                                via: TrustSource::UnattendedPassword,
                            };
                        } else {
                            auth_decision =
                                AuthDecision::Rejected("invalid unattended password".into());
                        }
                    }
                    _ => {
                        shared
                            .pairing
                            .lock()
                            .unwrap()
                            .rollback_password_attempt(auth_rate_bucket_ip, relayed_client_ip);
                        auth_decision = AuthDecision::RateLimited {
                            retry_after_secs: 2,
                        };
                    }
                }
            }
        }
    }
    // Release pre-auth concurrency slot and acquire active post-auth session slot (M-3),
    // enforcing configurable `max_concurrent_sessions` across native + WebRTC sessions.
    drop(preauth_permit);
    let _active_session_permit = if matches!(auth_decision, AuthDecision::Accepted { .. }) {
        let max_concurrent = shared
            .admin_state
            .settings
            .read()
            .unwrap()
            .max_concurrent_sessions
            .clamp(1, 16) as usize;
        if shared.admin_state.control_arbiter.participant_count() >= max_concurrent {
            auth_decision = AuthDecision::Rejected(format!(
                "maximum concurrent sessions reached ({max_concurrent})"
            ));
            None
        } else {
            match shared.active_session_sem.clone().try_acquire_owned() {
                Ok(p) => Some(p),
                Err(_) => {
                    auth_decision = AuthDecision::Rejected(
                        "maximum concurrent active host sessions reached".into(),
                    );
                    None
                }
            }
        }
    } else {
        None
    };

    let host_name_live = shared
        .admin_state
        .settings
        .read()
        .unwrap()
        .host_name
        .clone();
    let client_display_name = if client_hello.client_name.trim().is_empty() {
        client_node_id.short_fingerprint()
    } else {
        client_hello.client_name.clone()
    };

    use prismlink_plugin_core::IncomingRemotePolicy;
    let policy = if device_revoked {
        Some(prismlink_plugin_core::PerPeerAcl::default())
    } else {
        shared.admin_state.peer_policy(&client_node_id)?
    };
    if !device_revoked
        && policy
            .as_ref()
            .is_some_and(|a| a.effective_incoming_remote_policy() == IncomingRemotePolicy::Deny)
    {
        auth_decision = AuthDecision::Rejected("remote access denied by device policy".into());
    }
    // Optional Host-side session approval gate (30s operator decision via /admin or Desktop notification).
    let mut initial_session_permissions = SessionPermissions::default();
    let mut approval_denied_reason: Option<String> = None;
    let mut session_was_explicitly_approved = resumed_entry
        .as_ref()
        .is_some_and(|e| e.was_explicitly_approved);
    let (auth_trust_source, auth_already_paired) = match &auth_decision {
        AuthDecision::Accepted {
            via,
            already_paired,
            ..
        } => (
            Some(*via),
            *already_paired
                && matches!(
                    via,
                    TrustSource::PairingPin
                        | TrustSource::PreProvisioned
                        | TrustSource::TailscaleWhoIs
                ),
        ),
        _ => (None, false),
    };
    if let AuthDecision::Accepted {
        already_paired,
        via,
        ..
    } = &auth_decision
    {
        // Only persistently paired devices in TrustStore with per-device `skip_approval = true`
        // may bypass the operator approval gate (M-3 + per-device trust policy).
        let is_pre_paired = *already_paired
            && matches!(
                via,
                TrustSource::PairingPin | TrustSource::PreProvisioned | TrustSource::TailscaleWhoIs
            );
        let is_unattended_pw = matches!(via, TrustSource::UnattendedPassword);
        let client_skip_approval = shared
            .pairing
            .lock()
            .unwrap()
            .current_client(&client_node_id)
            .is_some_and(|c| c.skip_approval);
        // Validated 30-second `resume_token` reconnects inherit their already-approved session
        // unless the host downgraded policy from Unattended -> Ask after an unapproved connect.
        let ask = match policy
            .as_ref()
            .map(|a| a.effective_incoming_remote_policy())
        {
            Some(IncomingRemotePolicy::Ask) => !is_unattended_pw || require_approval,
            Some(IncomingRemotePolicy::Unattended) => !(is_pre_paired || is_unattended_pw),
            Some(IncomingRemotePolicy::Deny) => true,
            None => {
                require_approval
                    && !(skip_approval_for_paired && is_pre_paired && client_skip_approval)
            }
        };
        let resume_satisfies_approval = resumed_entry.as_ref().is_some_and(|e| {
            e.was_explicitly_approved
                || !matches!(
                    policy
                        .as_ref()
                        .map(|a| a.effective_incoming_remote_policy()),
                    Some(IncomingRemotePolicy::Ask)
                )
        });
        if device_revoked || (ask && !resume_satisfies_approval) {
            let pending_hello = HostHello {
                protocol_version: u32::from(PROTOCOL_VERSION),
                host_id: Bytes::copy_from_slice(shared.identity.node_id().as_bytes()),
                host_name: host_name_live.clone(),
                platform: shared.platform_os as i32,
                host_ed25519_pubkey: Bytes::copy_from_slice(&shared.identity.public_key_bytes()),
                auth_status: AuthStatus::PendingApproval as i32,
                auth_message: "awaiting host operator approval (30s)".into(),
                session: None,
                pairing_pin_verified: false,
                unattended_password_accepted: !device_revoked && stored_pw_hash.is_some(),
                resume_token: Bytes::new(),
                pake_server_msg: Bytes::new(),
                pake_server_confirm: Bytes::new(),
            };
            {
                let mut w = tcp_tx.lock().await;
                write_tcp_mux_frame(
                    &mut *w,
                    &TcpMuxFrame::new(
                        ChannelId::ControlSignaling,
                        Bytes::from(pending_hello.encode_to_vec()),
                    ),
                )
                .await?;
            }
            let admin_helper = HostAdminHandle::new(shared.admin_state.clone());
            let (req_id, approval_rx) = admin_helper.register_pending_approval(
                &client_node_id,
                &client_display_name,
                peer_addr,
                &if device_revoked {
                    "RePair".to_owned()
                } else {
                    format!("{via:?}")
                },
                Duration::from_secs(30),
                repair_stamp,
            );
            // The client waits for the final HostHello before sending any
            // application data. EOF, transport failure or premature input
            // ends this request, even if a decision arrives in the same poll.
            let mut early_input = [0u8; 1];
            let outcome = tokio::select! {
                biased;
                read = tokio::io::AsyncReadExt::read(&mut tcp_rx, &mut early_input) => {
                    admin_helper.remove_pending_approval(&req_id);
                    if newly_paired_in_trust_store {
                        shared.pairing.lock().unwrap().revoke_client(&client_node_id);
                    }
                    let detail = match read {
                        Ok(0) | Err(_) => "client disconnected during approval",
                        Ok(_) => "unexpected input during approval",
                    };
                    shared.admin_state.audit_log.record(
                        "session_approval",
                        &client_display_name,
                        client_node_id.to_string(),
                        peer_addr.to_string(),
                        "TLS",
                        detail.to_owned(),
                    );
                    return Ok(());
                }
                _ = shutdown_rx.changed() => {
                    admin_helper.remove_pending_approval(&req_id);
                    Err("host shutting down".to_owned())
                }
                res = tokio::time::timeout(Duration::from_secs(30), approval_rx) => {
                    match res {
                        Ok(Ok(ApprovalDecision::Accept(perms))) => Ok(perms),
                        Ok(Ok(ApprovalDecision::Reject(reason))) => Err(reason),
                        Ok(Err(_)) => Err("approval request cancelled".to_owned()),
                        Err(_) => {
                            admin_helper.remove_pending_approval(&req_id);
                            Err("host approval timed out (30s)".to_owned())
                        }
                    }
                }
            };
            match outcome {
                Ok(perms) => {
                    initial_session_permissions = perms;
                    session_was_explicitly_approved = true;
                }
                Err(reason) => {
                    shared.admin_state.audit_log.record(
                        "auth_rejected",
                        &client_display_name,
                        client_node_id.to_string(),
                        peer_addr.to_string(),
                        "TLS",
                        format!("approval_denied: {reason}"),
                    );
                    approval_denied_reason = Some(reason);
                }
            }
        }
    }
    if let Some(stamp) = repair_stamp
        && session_was_explicitly_approved
        && explicit_pin
        && matches!(auth_decision, AuthDecision::Accepted { .. })
        && approval_denied_reason.is_none()
    {
        if !shared.admin_state.restore_revoked(
            client_node_id,
            &client_pubkey,
            &client_display_name,
            (!peer_addr.ip().is_unspecified()).then_some(peer_addr.ip()),
            stamp,
        )? {
            approval_denied_reason = Some("device permissions changed".into());
        } else {
            // Do not carry forward legacy unattended or auto-unlock grants.
            let mut mgr = shared.pairing.lock().unwrap();
            let _guard = mgr.sync_clients()?;
            mgr.record_repaired_client(&client_pubkey, &client_display_name);
            mgr.trust_store()
                .save_to_path(&shared.config.authorized_clients_path())?;
        }
    }
    // A policy can change while the operator is answering an approval request.
    if matches!(auth_decision, AuthDecision::Accepted { .. })
        && let Some(current) = shared.admin_state.peer_policy(&client_node_id)?
    {
        if current.effective_incoming_remote_policy() == IncomingRemotePolicy::Deny
            || (policy.as_ref().is_some_and(|p| {
                p.effective_incoming_remote_policy() == IncomingRemotePolicy::Unattended
            }) && current.effective_incoming_remote_policy() == IncomingRemotePolicy::Ask)
        {
            approval_denied_reason = Some("device permissions changed".into());
        }
        initial_session_permissions =
            crate::device_policy::limit(initial_session_permissions, &current);
    }
    if approval_denied_reason.is_some() || !matches!(auth_decision, AuthDecision::Accepted { .. }) {
        if newly_paired_in_trust_store {
            shared
                .pairing
                .lock()
                .unwrap()
                .revoke_client(&client_node_id);
        }
    } else if newly_paired_in_trust_store {
        {
            let mut mgr = shared.pairing.lock().unwrap();
            let _guard = mgr.sync_clients()?;
            if let Err(e) = mgr
                .trust_store()
                .save_to_path(&shared.config.authorized_clients_path())
            {
                warn!(error = %e, "failed to persist newly paired client to authorized_clients.toml");
            }
        }
        if matches!(
            auth_decision,
            AuthDecision::Accepted {
                newly_paired: true,
                via: TrustSource::PairingPin,
                ..
            }
        ) {
            shared.admin_state.remember_client(
                client_node_id,
                &client_pubkey,
                &client_hello.client_name,
                (!peer_addr.ip().is_unspecified()).then_some(peer_addr.ip()),
            )?;
        }
    } else if matches!(auth_decision, AuthDecision::Accepted { .. }) {
        shared.admin_state.touch_trusted_client_endpoint(
            &client_node_id,
            (!peer_addr.ip().is_unspecified()).then_some(peer_addr.ip()),
            &client_hello.client_name,
        );
    }
    if let Some(rp) = resumed_perms {
        // Intersect resumed permissions with newly approved permissions so resume NEVER escalates (C-1).
        initial_session_permissions = SessionPermissions {
            allow_keyboard_mouse: initial_session_permissions.allow_keyboard_mouse
                && rp.allow_keyboard_mouse,
            allow_gamepad: initial_session_permissions.allow_gamepad && rp.allow_gamepad,
            allow_clipboard: initial_session_permissions.allow_clipboard && rp.allow_clipboard,
            allow_file_transfer: initial_session_permissions.allow_file_transfer
                && rp.allow_file_transfer,
            allow_remote_power: initial_session_permissions.allow_remote_power
                && rp.allow_remote_power,
            view_only: initial_session_permissions.view_only || rp.view_only,
        };
    }

    let host_caps = build_host_capabilities(&shared);
    let mut displays = shared.video_factory.probe_displays().unwrap_or_default();
    // Surface any Admin-created virtual display in NegotiatedSession displays so clients can select it.
    if let Some(admin_vd) = shared
        .admin_state
        .active_virtual_display
        .lock()
        .unwrap()
        .as_ref()
        && !displays
            .iter()
            .any(|d| d.display_id == admin_vd.display.display_id)
    {
        displays.push(admin_vd.display.clone());
    }

    let (auth_status, auth_message, negotiated_session, active_profile) = if let Some(reason) =
        approval_denied_reason
    {
        (AuthStatus::ApprovalDenied, reason, None, None)
    } else {
        match auth_decision {
            AuthDecision::Accepted { via, .. } => {
                let client_caps = client_hello.capabilities.unwrap_or_default();
                let (neg_ver, effective_caps) = negotiate_capabilities(&client_caps, &host_caps)?;
                let mut profile = profile_from_proto(
                    proto::LinkProfileKind::try_from(client_hello.detected_link_profile)
                        .unwrap_or(proto::LinkProfileKind::LanDirect),
                    (!client_hello.tailscale_derp_region.is_empty())
                        .then_some(client_hello.tailscale_derp_region.clone()),
                );
                // Enforce AGENTS.md §2.2 redline: never let a peer connecting over a relayed
                // tunnel escalate past the RelayTunnel ceiling (1150B UDP payload / 15 Mbps).
                if relay_tunnel.is_some()
                    && !matches!(
                        profile.kind,
                        LinkProfileKind::RelayTunnel | LinkProfileKind::TailscaleDerp
                    )
                {
                    profile = LinkProfile::relay_tunnel(profile.derp_region.clone());
                }
                // Apply Host transport overrides (Link Profile / MTU / Max Bitrate / Manual FEC floor)
                {
                    let hset = shared.admin_state.settings.read().unwrap();
                    apply_host_link_policy(&mut profile, &hset);
                }

                let apps_proto: Vec<proto::HostAppDescriptor> = {
                    let hset = shared.admin_state.settings.read().unwrap();
                    hset.apps
                        .iter()
                        .map(|a| proto::HostAppDescriptor {
                            id: a.id.clone(),
                            name: a.name.clone(),
                        })
                        .collect()
                };
                let session = NegotiatedSession {
                    negotiated_protocol_version: neg_ver,
                    host_udp_port: u32::from(shared.current_udp_port()),
                    active_link_profile: proto_from_link_kind(profile.kind) as i32,
                    max_udp_payload_bytes: profile.max_udp_payload_bytes as u32,
                    effective_capabilities: Some(effective_caps),
                    displays: displays.iter().map(display_to_proto).collect(),
                    virtual_mic_ready: matches!(
                        shared.audio.check_virtual_mic_readiness(),
                        VirtualMicStatus::Ready { .. }
                    ),
                    health_checks: shared
                        .health_checks
                        .iter()
                        .map(|h| proto::HealthCheckItem {
                            component: h.component.clone(),
                            ok: h.ok,
                            detail: h.detail.clone(),
                        })
                        .collect(),
                    apps: apps_proto,
                    session_id: secrets.session_id,
                };
                shared.admin_state.audit_log.record(
                    "connected",
                    if client_hello.client_name.trim().is_empty() {
                        client_node_id.short_fingerprint()
                    } else {
                        client_hello.client_name.clone()
                    },
                    client_node_id.to_string(),
                    peer_addr.to_string(),
                    format!("{:?}", profile.kind),
                    format!("authorized via {via:?}"),
                );
                info!(
                    %peer_addr,
                    %client_node_id,
                    session_id = format_args!("0x{:016x}", secrets.session_id),
                    ?via,
                    profile = ?profile.kind,
                    "authenticated TLS 1.3 client session"
                );
                (
                    AuthStatus::Accepted,
                    format!("authorized via {via:?}"),
                    Some(session),
                    Some(profile),
                )
            }
            AuthDecision::PinRequired => {
                if client_hello.resume_session_id == 0 {
                    HostAdminHandle::new(shared.admin_state.clone()).notify_pairing_attempt(
                        client_node_id,
                        &client_display_name,
                        peer_addr,
                    );
                }
                shared.admin_state.audit_log.record(
                    "auth_rejected",
                    client_hello.client_name.clone(),
                    client_node_id.to_string(),
                    peer_addr.to_string(),
                    "TLS",
                    "pin_required",
                );
                (
                    AuthStatus::PinRequired,
                    "6-digit pairing PIN required".into(),
                    None,
                    None,
                )
            }
            AuthDecision::PinInvalid => {
                shared.admin_state.audit_log.record(
                    "auth_rejected",
                    client_hello.client_name.clone(),
                    client_node_id.to_string(),
                    peer_addr.to_string(),
                    "TLS",
                    "pin_invalid",
                );
                (
                    AuthStatus::PinInvalid,
                    "invalid or expired pairing PIN".into(),
                    None,
                    None,
                )
            }
            AuthDecision::RateLimited { retry_after_secs } => {
                shared.admin_state.audit_log.record(
                    "auth_rejected",
                    client_hello.client_name.clone(),
                    client_node_id.to_string(),
                    peer_addr.to_string(),
                    "TLS",
                    format!("pin_rate_limited retry_after={retry_after_secs}s"),
                );
                (
                    AuthStatus::PinInvalid,
                    format!("too many failed PIN attempts; retry in {retry_after_secs}s"),
                    None,
                    None,
                )
            }
            AuthDecision::Rejected(reason) => {
                shared.admin_state.audit_log.record(
                    "auth_rejected",
                    client_hello.client_name.clone(),
                    client_node_id.to_string(),
                    peer_addr.to_string(),
                    "TLS",
                    reason.clone(),
                );
                (AuthStatus::Rejected, reason, None, None)
            }
        }
    };

    let mut session_resume_token = [0u8; 32];
    if active_profile.is_some() {
        rand::rngs::OsRng.fill_bytes(&mut session_resume_token);
    }

    let negotiated_high_res_scroll = negotiated_session
        .as_ref()
        .and_then(|s| s.effective_capabilities.as_ref())
        .is_some_and(|c| c.supports_high_res_scroll);
    let negotiated_cursor_capture_state = negotiated_session
        .as_ref()
        .and_then(|s| s.effective_capabilities.as_ref())
        .is_some_and(|c| c.supports_cursor_capture_state);
    let host_hello = HostHello {
        protocol_version: u32::from(PROTOCOL_VERSION),
        host_id: Bytes::copy_from_slice(shared.identity.node_id().as_bytes()),
        host_name: host_name_live,
        platform: shared.platform_os as i32,
        host_ed25519_pubkey: Bytes::copy_from_slice(&shared.identity.public_key_bytes()),
        auth_status: auth_status as i32,
        auth_message,
        session: negotiated_session,
        pairing_pin_verified: explicit_pin
            && auth_status == AuthStatus::Accepted
            && matches!(auth_trust_source, Some(TrustSource::PairingPin)),
        unattended_password_accepted: !device_revoked && stored_pw_hash.is_some(),
        resume_token: if active_profile.is_some() {
            Bytes::copy_from_slice(&session_resume_token)
        } else {
            Bytes::new()
        },
        pake_server_msg: Bytes::new(),
        pake_server_confirm: Bytes::new(),
    };

    struct SessionRegistryGuard {
        shared: Arc<ServerShared>,
        session_id: u64,
    }
    impl Drop for SessionRegistryGuard {
        fn drop(&mut self) {
            self.shared
                .sessions
                .write()
                .unwrap()
                .remove(&self.session_id);
            self.shared
                .live_resumes
                .lock()
                .unwrap()
                .remove(&self.session_id);
        }
    }

    // Register SessionID in the UDP router BEFORE sending HostHello so the client's immediate
    // post-handshake EncryptedKeepalive NAT punch can NEVER race ahead of session registration!
    let session_id = secrets.session_id;
    let (retire, mut retire_rx) = watch::channel(());
    let udp_in_rx_opt = if active_profile.is_some() {
        shared.live_resumes.lock().unwrap().insert(
            session_id,
            LiveResume {
                client: client_node_id,
                token: session_resume_token,
                retire,
            },
        );
        let (udp_in_tx, udp_in_rx) = mpsc::channel::<SessionDatagram>(512);
        shared
            .sessions
            .write()
            .unwrap()
            .insert(session_id, udp_in_tx);
        Some(udp_in_rx)
    } else {
        None
    };
    let _session_registry_guard = active_profile.is_some().then(|| SessionRegistryGuard {
        shared: shared.clone(),
        session_id,
    });

    {
        let mut w = tcp_tx.lock().await;
        write_tcp_mux_frame(
            &mut *w,
            &TcpMuxFrame::new(
                ChannelId::ControlSignaling,
                Bytes::from(host_hello.encode_to_vec()),
            ),
        )
        .await?;
    }

    let (Some(initial_profile), Some(mut udp_in_rx)) = (active_profile, udp_in_rx_opt) else {
        return Ok(());
    };

    let (kick_tx, mut kick_rx) = watch::channel(false);
    let (permissions_tx, mut permissions_rx) = watch::channel(initial_session_permissions);
    let (allow_handoff_init, max_concurrent_init) = {
        let s = shared.admin_state.settings.read().unwrap();
        (
            s.allow_control_handoff,
            s.max_concurrent_sessions.clamp(1, 16) as usize,
        )
    };
    let (effective_initial_permissions, initial_control_snap, mut arbiter_ev_rx) =
        match shared.admin_state.control_arbiter.try_register(
            session_id,
            client_display_name.clone(),
            initial_session_permissions,
            false,
            permissions_tx.clone(),
            allow_handoff_init,
            max_concurrent_init,
        ) {
            Ok(reg) => reg,
            Err(reason) => {
                let term = ControlEnvelope {
                    payload: Some(control_envelope::Payload::SessionTerminated(
                        proto::SessionTerminated {
                            reason: proto::DisconnectReason::KickedByAdmin as i32,
                            detail: reason,
                            allow_reconnect: true,
                        },
                    )),
                };
                {
                    let mut w = tcp_tx.lock().await;
                    let _ = write_tcp_mux_frame(
                        &mut *w,
                        &TcpMuxFrame::new(
                            ChannelId::ControlSignaling,
                            Bytes::from(term.encode_to_vec()),
                        ),
                    )
                    .await;
                }
                shared.sessions.write().unwrap().remove(&session_id);
                return Ok(());
            }
        };
    let (file_send_tx, mut file_send_rx) = mpsc::unbounded_channel::<(PathBuf, u64, [u8; 32])>();
    let (chat_tx, mut chat_rx) =
        mpsc::channel::<crate::admin_http::ChatLogEntry>(crate::admin_http::ROOM_CHAT_CHANNEL_CAP);
    let (browser_download_tx, mut browser_download_rx) =
        mpsc::channel::<(PathBuf, String, u64, [u8; 32])>(32);
    let host_file_send_sem = Arc::new(Semaphore::new(4));
    let clip_offer_sem = Arc::new(Semaphore::new(2));
    let link_label = match initial_profile.kind {
        LinkProfileKind::LanDirect => "LanDirect",
        LinkProfileKind::TailscaleP2p => "TailscaleP2p",
        LinkProfileKind::RelayP2p => "RelayP2p",
        LinkProfileKind::TailscaleDerp => "TailscaleDerp",
        LinkProfileKind::RelayTunnel => "RelayTunnel",
    };
    {
        shared.admin_state.active_sessions.write().unwrap().insert(
            session_id,
            ActiveNativeSessionEntry {
                info: ActiveSessionInfo {
                    session_id: session_id.to_string(),
                    client_name: client_display_name.clone(),
                    peer_addr: peer_addr.to_string(),
                    link_profile: link_label.to_owned(),
                    transport: "native-udp".to_owned(),
                    connected_since_unix: unix_now_secs(),
                    permissions: initial_session_permissions,
                    is_controller: shared.admin_state.control_arbiter.is_controller(session_id),
                },
                client_node_id,
                auth_source: auth_trust_source.unwrap_or(TrustSource::PreProvisioned),
                kick_tx,
                permissions_tx,
                file_send_tx: Some(file_send_tx),
                chat_tx: chat_tx.clone(),
            },
        );
    }
    for past in shared.admin_state.on_session_joined(Some(client_node_id)) {
        let _ = chat_tx.try_send(past);
    }

    // Emit Host desktop notification for newly admitted session.
    shared
        .admin_state
        .emit_event_notification(crate::HostEventNotification::ClientConnected {
            client_name: client_display_name.clone(),
            peer_addr: peer_addr.to_string(),
            link_profile: link_label.to_owned(),
        });

    // Push initial effective permissions (backward-compatible view-only enforcement for v0.1.0-v0.1.3
    // observers) AND initial authoritative ControlStateUpdate.
    {
        let mut w = tcp_tx.lock().await;
        if effective_initial_permissions != SessionPermissions::default() {
            let perm_env = ControlEnvelope {
                payload: Some(control_envelope::Payload::SessionPermissions(
                    session_permissions_to_proto(effective_initial_permissions),
                )),
            };
            let _ = write_tcp_mux_frame(
                &mut *w,
                &TcpMuxFrame::new(
                    ChannelId::ControlSignaling,
                    Bytes::from(perm_env.encode_to_vec()),
                ),
            )
            .await;
        }
        let ctrl_env = ControlEnvelope {
            payload: Some(control_envelope::Payload::ControlState(
                control_state_to_proto(&initial_control_snap),
            )),
        };
        let _ = write_tcp_mux_frame(
            &mut *w,
            &TcpMuxFrame::new(
                ChannelId::ControlSignaling,
                Bytes::from(ctrl_env.encode_to_vec()),
            ),
        )
        .await;
        // NegotiatedSession carries the path kind and MTU only. Use the same
        // control message as roaming for custom initial bitrate and FEC limits.
        let defaults = profile_from_proto(proto_from_link_kind(initial_profile.kind), None);
        if initial_profile.max_bitrate_kbps != defaults.max_bitrate_kbps
            || initial_profile.base_fec_ratio_permille != defaults.base_fec_ratio_permille
        {
            let update = link_profile_update(&initial_profile);
            let _ = write_tcp_mux_frame(
                &mut *w,
                &TcpMuxFrame::new(
                    ChannelId::ControlSignaling,
                    Bytes::from(update.encode_to_vec()),
                ),
            )
            .await;
        }
    }

    let (tx_cipher_raw, mut rx_cipher) =
        UdpCipherSession::new(SessionRole::Host, &secrets, &initial_profile).split();
    let tx_cipher = Arc::new(Mutex::new(tx_cipher_raw));
    let initial_peer_dest = relay_tunnel.map(|(relay_addr, ticket, _)| PeerUdpDest {
        addr: relay_addr,
        relay_ticket: Some(ticket),
    });
    let _relay_ticket_guard = relay_tunnel.map(|(_relay_addr, ticket, _)| {
        shared
            .active_relay_tickets
            .write()
            .unwrap()
            .insert(ticket.ticket_id, ticket);
        RelayTicketGuard {
            tickets: shared.active_relay_tickets.clone(),
            ticket_id: ticket.ticket_id,
        }
    });
    if let Some((relay_addr, ticket, _)) = relay_tunnel {
        // Prime UDP relay binding immediately so Relay sends `PLCH` and validates Host's UDP endpoint.
        let bind_pkt = wrap_relay_udp_packet(ticket, true, &[]);
        let sock = shared.udp_sock.read().unwrap().clone();
        let _ = sock.send_to(&bind_pkt, relay_addr).await;
    }
    let peer_udp_addr: Arc<RwLock<Option<PeerUdpDest>>> = Arc::new(RwLock::new(initial_peer_dest));
    let active_profile_state = Arc::new(RwLock::new(initial_profile.clone()));
    let abr_state = Arc::new(Mutex::new(AbrController::new(initial_profile)));
    let abr_enabled = Arc::new(AtomicBool::new(true));

    // Spawn UDP input, voice uplink, camera uplink & validated PathChallenge/PathResponse migration task
    let input_tx_cipher = tx_cipher.clone();
    let input_peer = peer_udp_addr.clone();
    let input_injector = shared.input.clone();
    let input_audio = shared.audio.clone();
    let input_audio_enabled = shared.audio_enabled;
    let input_vcam = shared.virtual_camera.clone();
    let input_settings = shared.admin_state.clone();
    let input_arbiter = shared.admin_state.control_arbiter.clone();
    let input_media_hub = shared.media_hub.clone();
    let input_session_id = session_id;
    let mut input_perms_rx = permissions_rx.clone();
    let input_udp_sock_slot = shared.udp_sock.clone();
    let peer_tcp_ip = peer_addr.ip().to_canonical();
    let client_wants_voice_uplink = Arc::new(AtomicBool::new(false));
    let client_wants_voice_in = client_wants_voice_uplink.clone();
    let input_activity_epoch = Instant::now();
    let last_key_activity_ms = Arc::new(AtomicU64::new(0));
    let last_mouse_activity_ms = Arc::new(AtomicU64::new(0));
    let last_key_ms_in = last_key_activity_ms.clone();
    let last_mouse_ms_in = last_mouse_activity_ms.clone();
    // Dedicated bounded channels keep Opus voice decode and I420/H.264 camera uplink
    // strictly off the P0 1 kHz mouse/keyboard input task.
    let (voice_up_tx, mut voice_up_rx) = mpsc::channel::<Vec<u8>>(32);
    let voice_up_settings = input_settings.clone();
    let voice_up_audio = input_audio.clone();
    let voice_up_task = tokio::spawn(async move {
        let mut voice_jitter: Option<AudioJitterDecoder> = None;
        while let Some(pkt_bytes) = voice_up_rx.recv().await {
            if let Ok((_ch, pkt)) = decode_audio_datagram(&pkt_bytes) {
                if voice_jitter.is_none() {
                    voice_jitter = AudioJitterDecoder::new_with_channels(1, 10).ok();
                }
                if let Some(jitter) = &mut voice_jitter {
                    for frame in jitter.push_and_decode(pkt) {
                        voice_up_settings.vmic_mixer.push_session_pcm(
                            input_session_id,
                            &frame.samples,
                            &voice_up_audio,
                        );
                    }
                }
            }
        }
    });

    let (cam_up_tx, mut cam_up_rx) = mpsc::channel::<Vec<u8>>(64);
    let cam_up_vcam = input_vcam.clone();
    let cam_up_task = tokio::spawn(async move {
        let mut cam_reasm = CameraUplinkReassembler::default();
        while let Some(pkt_bytes) = cam_up_rx.recv().await {
            if let Some(frame) = cam_reasm.push_datagram(&pkt_bytes) {
                if frame.codec_tag == CAMERA_WIRE_CODEC_RAW_I420 {
                    // Strictly bound frame dimensions & use checked arithmetic to prevent
                    // huge allocations or integer overflow on untrusted I420 headers (M-6).
                    let valid_dims = (16..=3840).contains(&frame.width)
                        && (16..=2160).contains(&frame.height)
                        && frame.width.is_multiple_of(2)
                        && frame.height.is_multiple_of(2);
                    if valid_dims {
                        let w = frame.width as usize;
                        let h = frame.height as usize;
                        if let Some(y_len) = w.checked_mul(h)
                            && let Some(uv_len) = (w / 2).checked_mul(h / 2)
                            && let Some(uv2) = uv_len.checked_mul(2)
                            && let Some(total_len) = y_len.checked_add(uv2)
                            && frame.payload.len() >= total_len
                        {
                            let buf = Bytes::from(frame.payload);
                            let i420 = CameraFrameI420 {
                                width: frame.width,
                                height: frame.height,
                                pts_us: frame.pts_us,
                                y_plane: buf.slice(..y_len),
                                u_plane: buf.slice(y_len..y_len + uv_len),
                                v_plane: buf.slice(y_len + uv_len..total_len),
                            };
                            let _ = cam_up_vcam.push_frame_i420(&i420);
                        }
                    }
                } else if frame.codec_tag == CAMERA_WIRE_CODEC_H264 {
                    let _ = cam_up_vcam.push_encoded_packet(
                        VideoCodec::H264,
                        &frame.payload,
                        frame.pts_us,
                    );
                }
            }
        }
    });

    let active_pad_count = Arc::new(AtomicU8::new(0));
    let haptics_wake = Arc::new(tokio::sync::Notify::new());
    let haptics_pad_count_in = active_pad_count.clone();
    let haptics_wake_in = haptics_wake.clone();

    let input_task = tokio::spawn(async move {
        let mut discrete_rx = DiscreteInputReceiver::new();
        let mut plaintext = Vec::with_capacity(1500);
        let mut pending_migration: Option<(PeerUdpDest, [u8; 8], Instant)> = None;
        let mut last_challenge_sent: Option<Instant> = None;
        let mut cached_policy = (true, true, true, true);
        let mut last_policy_refresh: Option<Instant> = None;
        let mut logged_first_key = false;

        while let Some((wire, from, relay_id)) = udp_in_rx.recv().await {
            // A failed direct handoff can return via the original tunnel.
            // Only this session's registered relay and ticket can use that route.
            let source = if let Some(id) = relay_id {
                let Some(peer) = initial_peer_dest.filter(|p| {
                    p.addr.port() == from.port()
                        && p.addr.ip().to_canonical() == from.ip().to_canonical()
                        && p.relay_ticket.is_some_and(|t| t.ticket_id == id)
                }) else {
                    continue;
                };
                peer
            } else {
                PeerUdpDest {
                    addr: from,
                    relay_ticket: None,
                }
            };
            let Ok(outer) = rx_cipher.open_packet_into(&wire, &mut plaintext) else {
                continue;
            };

            // Fast read-lock check on peer_udp_addr (zero write-lock contention on steady-state packets).
            let current_peer = *input_peer.read().unwrap();
            match current_peer {
                None if from.ip().to_canonical() == peer_tcp_ip => {
                    // Initial post-TLS NAT punch from the authenticated TCP peer IP registers directly.
                    *input_peer.write().unwrap() = Some(source);
                    // Immediately trigger a fresh IDR keyframe on initial UDP bind so Frame 1
                    // is never permanently lost to TCP/UDP startup ordering races (Issue 1).
                    input_media_hub.request_video_idr_immediate_for_session(input_session_id, 0);
                    debug!(
                        session_id = format_args!("0x{:016x}", outer.session_id),
                        new_addr = %from,
                        "registered initial client UDP address (requested immediate IDR)"
                    );
                }
                None => {
                    // Initial UDP source IP differs from TCP peer IP -> require PathChallenge/PathResponse (R2-M6).
                    if outer.pkt_type == UdpPacketType::PathResponse && plaintext.len() == 8 {
                        if let Some((cand_addr, expected_tok, issued_at)) = pending_migration
                            && cand_addr == source
                            && issued_at.elapsed() <= Duration::from_secs(2)
                            && plaintext.as_slice() == expected_tok.as_slice()
                        {
                            *input_peer.write().unwrap() = Some(source);
                            pending_migration = None;
                            input_media_hub
                                .request_video_idr_immediate_for_session(input_session_id, 0);
                            info!(
                                session_id = format_args!("0x{:016x}", outer.session_id),
                                new_addr = %from,
                                "validated initial off-IP client UDP address via PathChallenge/PathResponse (requested immediate IDR)"
                            );
                        }
                        continue;
                    }
                    if last_challenge_sent.is_none_or(|t| t.elapsed() >= Duration::from_millis(500))
                    {
                        let mut token = [0u8; 8];
                        rand::rngs::OsRng.fill_bytes(&mut token);
                        let now = Instant::now();
                        pending_migration = Some((source, token, now));
                        last_challenge_sent = Some(now);
                        let challenge_wire = {
                            let mut c = input_tx_cipher.lock().unwrap();
                            c.seal_packet(
                                UdpPacketType::PathChallenge,
                                outer_flags::PATH_MIGRATION,
                                &token,
                            )
                        };
                        if let Ok((_, wire_ch)) = challenge_wire {
                            let sock = input_udp_sock_slot.read().unwrap().clone();
                            let _ = sock.send_to(&wire_ch, from).await;
                        }
                    }
                    continue;
                }
                Some(existing) if existing != source => {
                    // Validated QUIC-style PATH_CHALLENGE / PATH_RESPONSE before switching high-bitrate video egress (M-2).
                    if outer.pkt_type == UdpPacketType::PathResponse && plaintext.len() == 8 {
                        if let Some((cand_addr, expected_tok, issued_at)) = pending_migration
                            && cand_addr == source
                            && issued_at.elapsed() <= Duration::from_secs(2)
                            && plaintext.as_slice() == expected_tok.as_slice()
                        {
                            *input_peer.write().unwrap() = Some(source);
                            pending_migration = None;
                            info!(
                                session_id = format_args!("0x{:016x}", outer.session_id),
                                old_addr = %existing.addr,
                                new_addr = %from,
                                "validated UDP path migration via PathChallenge/PathResponse"
                            );
                        }
                        continue;
                    }
                    // Rate-limit outgoing path challenges to <= 2/sec to prevent reflection abuse.
                    if last_challenge_sent.is_none_or(|t| t.elapsed() >= Duration::from_millis(500))
                    {
                        let mut token = [0u8; 8];
                        rand::rngs::OsRng.fill_bytes(&mut token);
                        let now = Instant::now();
                        pending_migration = Some((source, token, now));
                        last_challenge_sent = Some(now);
                        let challenge_wire = {
                            let mut c = input_tx_cipher.lock().unwrap();
                            c.seal_packet(
                                UdpPacketType::PathChallenge,
                                outer_flags::PATH_MIGRATION,
                                &token,
                            )
                        };
                        if let Ok((_, wire_ch)) = challenge_wire {
                            let sock = input_udp_sock_slot.read().unwrap().clone();
                            let challenge = match source.relay_ticket {
                                Some(ticket) => {
                                    Bytes::from(wrap_relay_udp_packet(ticket, true, &wire_ch))
                                }
                                None => wire_ch,
                            };
                            let _ = sock.send_to(&challenge, source.addr).await;
                        }
                    }
                    // Do not switch egress or process unvalidated migration path yet.
                    continue;
                }
                Some(_) => {}
            }

            if outer.pkt_type == UdpPacketType::EncryptedKeepalive {
                // Echo encrypted UDP RTT Ping (`[0x01, nonce_u64_be]`) immediately on the UDP
                // data path as Pong (`[0x02, nonce_u64_be]`), bypassing TCP control locks.
                // Empty legacy keepalives remain silently absorbed for backwards compatibility.
                if plaintext.len() >= 9 && plaintext[0] == 0x01 {
                    let mut pong = [0u8; 9];
                    pong[0] = 0x02;
                    pong[1..9].copy_from_slice(&plaintext[1..9]);
                    let pong_wire = {
                        let mut c = input_tx_cipher.lock().unwrap();
                        c.seal_packet(UdpPacketType::EncryptedKeepalive, 0, &pong)
                    };
                    if let Ok((_, wire_pong)) = pong_wire {
                        let sock = input_udp_sock_slot.read().unwrap().clone();
                        let peer_snap = *input_peer.read().unwrap();
                        if let Some(p) = peer_snap
                            && let Some(ticket) = p.relay_ticket
                        {
                            let mut relay_buf = Vec::with_capacity(wire_pong.len() + 24);
                            wrap_relay_udp_packet_into(ticket, true, &wire_pong, &mut relay_buf);
                            let _ = sock.send_to(&relay_buf, p.addr).await;
                        } else {
                            let _ = sock.send_to(&wire_pong, from).await;
                        }
                    }
                }
                continue;
            }
            if matches!(
                outer.pkt_type,
                UdpPacketType::PathChallenge | UdpPacketType::PathResponse
            ) || plaintext.is_empty()
            {
                continue;
            }

            // Refresh cached policy booleans immediately on any permission/role change, or every 50ms
            // for live host settings toggles (zero 50ms takeover lag when promoted to Controller!).
            if input_perms_rx.has_changed().unwrap_or(false)
                || last_policy_refresh.is_none_or(|t| t.elapsed() >= Duration::from_millis(50))
            {
                let s = input_settings.settings.read().unwrap();
                let perms = *input_perms_rx.borrow_and_update();
                cached_policy = (
                    s.allow_keyboard_mouse && perms.allow_keyboard_mouse && !perms.view_only,
                    s.allow_gamepad && perms.allow_gamepad && !perms.view_only,
                    s.virtual_camera_enabled && !perms.view_only,
                    s.virtual_mic_enabled && !perms.view_only,
                );
                last_policy_refresh = Some(Instant::now());
            }
            let (mut allow_km, mut allow_gp, mut allow_vcam, mut allow_vmic) = cached_policy;
            // Lock-free atomic single-controller check on EVERY 1kHz input packet (zero 50ms lag!).
            if !input_arbiter.is_controller(input_session_id) {
                allow_km = false;
                allow_gp = false;
                allow_vcam = false;
                allow_vmic = false;
            }

            match ChannelId::from_u8(plaintext[0]) {
                Ok(ChannelId::HighFreqInput) => {
                    if let Ok((_hdr, records)) = decode_high_freq_batch(&plaintext) {
                        for rec in records {
                            match rec {
                                HighFreqInputRecord::RelativeMouse { dx, dy } => {
                                    if allow_km {
                                        last_mouse_ms_in.store(
                                            input_activity_epoch.elapsed().as_millis().max(1)
                                                as u64,
                                            Ordering::Relaxed,
                                        );
                                        let _ = input_injector
                                            .move_mouse_relative(f32::from(dx), f32::from(dy));
                                    }
                                }
                                HighFreqInputRecord::AbsoluteMouse {
                                    norm_x_u16,
                                    norm_y_u16,
                                    display_id,
                                } => {
                                    if allow_km {
                                        last_mouse_ms_in.store(
                                            input_activity_epoch.elapsed().as_millis().max(1)
                                                as u64,
                                            Ordering::Relaxed,
                                        );
                                        let _ = input_injector.move_mouse_absolute(
                                            f32::from(norm_x_u16) / 65535.0,
                                            f32::from(norm_y_u16) / 65535.0,
                                            u32::from(display_id),
                                        );
                                    }
                                }
                                HighFreqInputRecord::MouseScroll { dx, dy } => {
                                    if allow_km {
                                        let (sdx, sdy) = if negotiated_high_res_scroll {
                                            (f32::from(dx) / 120.0, f32::from(dy) / 120.0)
                                        } else {
                                            (f32::from(dx), f32::from(dy))
                                        };
                                        let _ = input_injector.mouse_scroll(sdx, sdy);
                                    }
                                }
                                HighFreqInputRecord::GamepadAnalog {
                                    slot,
                                    lx,
                                    ly,
                                    rx,
                                    ry,
                                    lt,
                                    rt,
                                } => {
                                    if allow_gp && (slot as usize) < 4 {
                                        input_arbiter.update_pad(input_session_id, slot, |st| {
                                            st.left_stick_x = lx;
                                            st.left_stick_y = ly;
                                            st.right_stick_x = rx;
                                            st.right_stick_y = ry;
                                            st.left_trigger = lt;
                                            st.right_trigger = rt;
                                        });
                                    }
                                }
                                HighFreqInputRecord::GamepadImu { slot, gyro, accel } => {
                                    if allow_gp && (slot as usize) < 4 {
                                        input_arbiter.update_pad(input_session_id, slot, |st| {
                                            st.gyro_xyz = Some(gyro);
                                            st.accel_xyz = Some(accel);
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
                Ok(ChannelId::DiscreteInput) => {
                    if let Ok((events, _peer_ack)) = discrete_rx.receive_packet(&plaintext) {
                        for ev in events {
                            let is_gp =
                                matches!(ev.event, DiscreteEventKind::GamepadButtons { .. });
                            if (is_gp && allow_gp) || (!is_gp && allow_km) {
                                if matches!(ev.event, DiscreteEventKind::Key { .. }) {
                                    last_key_ms_in.store(
                                        input_activity_epoch.elapsed().as_millis().max(1) as u64,
                                        Ordering::Relaxed,
                                    );
                                }
                                if !logged_first_key
                                    && let DiscreteEventKind::Key { hid_usage, pressed } = ev.event
                                {
                                    logged_first_key = true;
                                    debug!(
                                        session_id = format_args!("0x{:016x}", outer.session_id),
                                        hid_usage = format_args!("0x{:02x}", hid_usage),
                                        pressed,
                                        "Received first client DiscreteInput key event"
                                    );
                                }
                                apply_discrete_event(&input_arbiter, input_session_id, ev.event);
                            }
                        }
                        // Send compact 8-byte SACK back on DiscreteInput channel
                        let (ack_seq, ack_bitmap) = discrete_rx.ack_state();
                        let sack = prismlink_protocol::DiscreteInputInnerHeader {
                            channel_id: ChannelId::DiscreteInput,
                            event_count: 0,
                            peer_ack_seq: ack_seq,
                            peer_ack_bitmap: ack_bitmap,
                        }
                        .encode();
                        let sealed = {
                            let mut c = input_tx_cipher.lock().unwrap();
                            c.seal_packet(UdpPacketType::EncryptedData, 0, &sack)
                        };
                        if let Ok((_, wire_ack)) = sealed {
                            let sock = input_udp_sock_slot.read().unwrap().clone();
                            let peer_opt = *input_peer.read().unwrap();
                            if let Some(peer) = peer_opt
                                && let Some(ticket) = peer.relay_ticket
                            {
                                let wrapped = wrap_relay_udp_packet(ticket, true, &wire_ack);
                                let _ = sock.send_to(&wrapped, peer.addr).await;
                            } else {
                                let _ = sock.send_to(&wire_ack, from).await;
                            }
                        }
                    }
                }
                Ok(ChannelId::VoiceUp) => {
                    if allow_vmic
                        && input_audio_enabled
                        && client_wants_voice_in.load(Ordering::Acquire)
                    {
                        let _ = voice_up_tx.try_send(plaintext.clone());
                    }
                }
                Ok(ChannelId::CameraUplink) => {
                    let owns_vcam = input_settings.vcam_owner_session_id.load(Ordering::Acquire)
                        == input_session_id;
                    if allow_vcam && owns_vcam {
                        let _ = cam_up_tx.try_send(plaintext.clone());
                    }
                }
                _ => {}
            }
        }
    });

    // Spawn gamepad haptics downlink feedback loop (polls uinput/uhid/ViGEm rumble -> UDP HapticsDown)
    // Parks lazily via `Notify` at 0 Hz when no gamepad is active on this session!
    let haptics_arbiter = shared.admin_state.control_arbiter.clone();
    let haptics_gamepad = shared.gamepad.clone();
    let haptics_cipher = tx_cipher.clone();
    let haptics_peer = peer_udp_addr.clone();
    let haptics_sock_slot = shared.udp_sock.clone();
    let haptics_task = tokio::spawn(async move {
        if !haptics_gamepad.is_supported() {
            return;
        }
        let mut seq: u16 = 0;
        let mut tick = tokio::time::interval(Duration::from_millis(8));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            if haptics_pad_count_in.load(Ordering::Acquire) == 0 {
                haptics_wake_in.notified().await;
                tick.reset();
                continue;
            }
            tick.tick().await;
            let events = haptics_arbiter.pad_feedback(session_id, &haptics_gamepad);
            if events.is_empty() {
                if haptics_arbiter.attached_pad_count(session_id) == 0 {
                    haptics_pad_count_in.store(0, Ordering::Release);
                }
                continue;
            }
            let Some(peer) = *haptics_peer.read().unwrap() else {
                continue;
            };
            let haptics_sock = haptics_sock_slot.read().unwrap().clone();
            for ev in events {
                seq = seq.wrapping_add(1);
                let inner = encode_haptics_datagram(seq, &ev);
                let sealed = {
                    let mut c = haptics_cipher.lock().unwrap();
                    c.seal_packet(UdpPacketType::EncryptedData, 0, &inner)
                };
                if let Ok((_, wire)) = sealed {
                    if let Some(tid) = peer.relay_ticket {
                        let wrapped = wrap_relay_udp_packet(tid, true, &wire);
                        let _ = haptics_sock.send_to(&wrapped, peer.addr).await;
                    } else {
                        let _ = haptics_sock.send_to(&wire, peer.addr).await;
                    }
                }
            }
        }
    });

    // Bidirectional anti-loop lazy-fetch clipboard coordinator
    let clip_engine = Arc::new(Mutex::new(ClipboardSyncEngine::new()));
    let pending_clip_fetches: PendingClipFetches = Arc::new(Mutex::new(HashMap::new()));
    let clip_fetch_sem = Arc::new(Semaphore::new(2));
    let clip_lazy_fetcher: Arc<dyn ClipboardLazyFetcher> = Arc::new(SessionClipboardLazyFetcher {
        tcp_tx: tcp_tx.clone(),
        pending: pending_clip_fetches.clone(),
        policy: shared
            .daemon_clipboard_tracker
            .as_ref()
            .map(|tracker| tracker.clipboard_policy()),
        clip_engine: clip_engine.clone(),
    });
    let clipboard_sync_enabled = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let clipboard_dir_mode = Arc::new(AtomicU8::new(0)); // 0=Both, 1=C2H, 2=H2C

    let clipboard_watch_task = if let Some(cb) = shared.clipboard.clone() {
        let mut rx = cb.subscribe_local_changes();
        let eng = clip_engine.clone();
        let tx = tcp_tx.clone();
        let enabled_flag = clipboard_sync_enabled.clone();
        let dir_flag = clipboard_dir_mode.clone();
        let host_admin_ref = shared.admin_state.clone();
        let clip_perms_rx = permissions_rx.clone();
        let clip_daemon_tracker = shared.daemon_clipboard_tracker.clone();
        Some(tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(local_offer) => {
                        if clip_daemon_tracker
                            .as_ref()
                            .is_some_and(|t| t.is_peer_v2_active(client_node_id))
                        {
                            // Native paired peer is already syncing via PeerDaemon Clipboard V2.
                            continue;
                        }
                        if !enabled_flag.load(std::sync::atomic::Ordering::Acquire) {
                            continue;
                        }
                        if !clip_perms_rx.borrow().can_clipboard() {
                            continue;
                        }
                        let client_dir = dir_flag.load(std::sync::atomic::Ordering::Acquire);
                        let (host_clip_enabled, host_dir) = {
                            let s = host_admin_ref.settings.read().unwrap();
                            (s.clipboard_enabled, s.clipboard_direction.clone())
                        };
                        // Block Host->Client broadcast if Host disabled clipboard or either side restricts to ClientToHost (R2-H5)
                        if !host_clip_enabled || client_dir == 1 || host_dir == "client_to_host" {
                            continue;
                        }
                        let decision = eng.lock().unwrap().on_local_change(
                            Instant::now(),
                            local_offer.sha256_hash,
                            local_offer.formats,
                        );
                        if let LocalClipboardDecision::BroadcastOffer(offer) = decision {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::ClipboardOffer(
                                    clipboard_offer_to_proto(&offer),
                                )),
                            };
                            let mut w = tx.lock().await;
                            let _ = write_tcp_mux_frame(
                                &mut *w,
                                &TcpMuxFrame::new(
                                    ChannelId::Clipboard,
                                    Bytes::from(env.encode_to_vec()),
                                ),
                            )
                            .await;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        }))
    } else {
        None
    };

    // Active per-session video pacers (`0` = primary display, `1..=3` = concurrent secondary displays)
    // backed by Host-wide `SharedMediaHub` (zero duplicate GPU capture/encode!),
    // downlink audio task, virtual displays, privacy mode, speaker mute guard, hooks & file transfers
    let mut active_media_streams: HashMap<u8, VideoPacerHandle> = HashMap::new();
    // A session keeps its receive window when a display, profile or pacer changes.
    let wire_frames: [Arc<AtomicU32>; MAX_CONCURRENT_VIDEO_STREAMS] =
        std::array::from_fn(|_| Arc::default());
    let mut active_video_cfg: Option<StreamVideoConfig> = None;
    let mut active_override_factory: Option<Arc<dyn VideoPipelineFactory>> = None;
    let mut active_virtual_display_ids: Vec<u32> = Vec::new();
    let mut privacy_engaged = false;
    let mut active_audio: Option<tokio::task::JoinHandle<()>> = None;
    let mut speaker_mute_guard: Option<HostSpeakerMuteGuard> = None;
    let mut media_cfg_rx = shared.media_hub.subscribe_config_events();
    let mut requested_pads = [None; 4];
    let mut pad_retry = tokio::time::interval(Duration::from_secs(1));
    pad_retry.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    type ActiveHookState = (HookContext, Option<String>, Option<String>, Option<String>);
    let mut active_hook_ctx: Option<ActiveHookState> = None;
    let mut launched_app_pgid: Option<u32> = None;
    let mut quit_app_on_disconnect = false;
    let mut incoming_files: HashMap<u64, Arc<Mutex<IncomingFileReceiver>>> = HashMap::new();
    type HostFileOfferMap =
        Arc<Mutex<HashMap<u64, (PathBuf, tokio::sync::oneshot::Sender<(bool, u32, u64)>)>>>;
    let pending_host_file_offers: HostFileOfferMap = Arc::new(Mutex::new(HashMap::new()));
    type PushReceipts = Arc<Mutex<HashMap<u64, tokio::sync::oneshot::Sender<bool>>>>;
    let push_receipts: PushReceipts = Arc::new(Mutex::new(HashMap::new()));
    let browser_hash_sem = Arc::new(Semaphore::new(2));
    let session_abort_flag = Arc::new(AtomicBool::new(false));
    let next_host_transfer_id = Arc::new(AtomicU64::new(100_000));
    struct ActiveNativeTaskGuard(Arc<HostAdminState>);
    impl Drop for ActiveNativeTaskGuard {
        fn drop(&mut self) {
            if self.0.active_native_tasks.fetch_sub(1, Ordering::AcqRel) == 1 {
                self.0.sessions_drained_notify.notify_waiters();
            }
        }
    }
    shared
        .admin_state
        .active_native_tasks
        .fetch_add(1, Ordering::AcqRel);
    let _native_task_guard = ActiveNativeTaskGuard(shared.admin_state.clone());

    let mut disconnect_reason = "client_disconnected".to_owned();
    let mut clean_stop_requested = false;
    let mut did_auto_unlock = false;
    let mut replaced_by_resume = false;
    let mut termination_notice: Option<(proto::DisconnectReason, String)> = None;
    let mut cursor_hysteresis = CursorCaptureHysteresis::default();
    let mut cursor_probe_inflight: Option<
        tokio::sync::oneshot::Receiver<Option<crate::CursorCaptureSnapshot>>,
    > = None;
    let mut cursor_probe_tick = tokio::time::interval(Duration::from_millis(50));
    cursor_probe_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut cursor_idle_skip: u8 = 0;
    let mut tcp_mux_reader = TcpMuxReader::new(tcp_rx);

    // TCP Control, Clipboard, VirtualDisplay & FileTransfer loop
    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                let kind = crate::HostShutdownKind::from_u8(
                    shared.admin_state.shutdown_kind.load(Ordering::Acquire),
                );
                let (proto_reason, detail) = match kind {
                    crate::HostShutdownKind::OsPowerOff => (
                        proto::DisconnectReason::HostShuttingDown,
                        "remote host is shutting down".to_owned(),
                    ),
                    crate::HostShutdownKind::ServiceStopped => (
                        proto::DisconnectReason::HostStopped,
                        "remote host service stopped".to_owned(),
                    ),
                };
                termination_notice = Some((proto_reason, detail));
                disconnect_reason = "host_shutdown".to_owned();
                break;
            }
            _ = kick_rx.changed() => {
                if *kick_rx.borrow() {
                    info!(session_id = format_args!("0x{session_id:016x}"), "Client session disconnected by Host Admin/Tray");
                    termination_notice = Some((
                        proto::DisconnectReason::KickedByAdmin,
                        "disconnected by host administrator".to_owned(),
                    ));
                    disconnect_reason = "kicked_by_admin".to_owned();
                    break;
                }
            }
            Ok(()) = retire_rx.changed() => {
                replaced_by_resume = true;
                disconnect_reason = "session_replaced".to_owned();
                termination_notice = Some((
                    proto::DisconnectReason::SessionReplaced,
                    "session resumed on another connection".to_owned(),
                ));
                break;
            }
            // A grant or a freed host slot may arrive without another physical plug event.
            _ = pad_retry.tick(), if requested_pads.iter().any(Option::is_some) => {
                if permissions_rx.borrow().can_gamepad()
                    && shared.admin_state.settings.read().unwrap().allow_gamepad
                    && shared.gamepad.is_supported()
                {
                    for (slot, kind) in requested_pads.iter().enumerate() {
                        if let Some(kind) = kind {
                            let _ = shared.admin_state.control_arbiter.attach_pad(
                                session_id, slot as u8, *kind, &shared.gamepad,
                            );
                        }
                    }
                    let count = shared
                        .admin_state
                        .control_arbiter
                        .attached_pad_count(session_id);
                    active_pad_count.store(count, Ordering::Release);
                    if count > 0 {
                        haptics_wake.notify_one();
                    }
                }
            }
            Ok(()) = permissions_rx.changed() => {
                let perms = *permissions_rx.borrow();
                let env = ControlEnvelope {
                    payload: Some(control_envelope::Payload::SessionPermissions(
                        session_permissions_to_proto(perms),
                    )),
                };
                let mut w = tcp_tx.lock().await;
                let _ = write_tcp_mux_frame(
                    &mut *w,
                    &TcpMuxFrame::new(
                        ChannelId::ControlSignaling,
                        Bytes::from(env.encode_to_vec()),
                    ),
                )
                .await;
            }
            Some(arb_ev) = arbiter_ev_rx.recv() => {
                match arb_ev {
                    crate::ControlArbiterEvent::StateChanged(snap) => {
                        let env = ControlEnvelope {
                            payload: Some(control_envelope::Payload::ControlState(
                                control_state_to_proto(&snap),
                            )),
                        };
                        let mut w = tcp_tx.lock().await;
                        let _ = write_tcp_mux_frame(
                            &mut *w,
                            &TcpMuxFrame::new(
                                ChannelId::ControlSignaling,
                                Bytes::from(env.encode_to_vec()),
                            ),
                        )
                        .await;
                    }
                    crate::ControlArbiterEvent::HandoffRequested(req) => {
                        let env = ControlEnvelope {
                            payload: Some(control_envelope::Payload::ControlHandoffRequest(
                                proto::ControlHandoffRequest {
                                    request_id: req.request_id,
                                    requester_session_id: req.requester_session_id,
                                    requester_name: req.requester_name,
                                    reason: req.reason,
                                    timeout_secs: req.timeout_secs,
                                },
                            )),
                        };
                        let mut w = tcp_tx.lock().await;
                        let _ = write_tcp_mux_frame(
                            &mut *w,
                            &TcpMuxFrame::new(
                                ChannelId::ControlSignaling,
                                Bytes::from(env.encode_to_vec()),
                            ),
                        )
                        .await;
                    }
                    crate::ControlArbiterEvent::HandoffResolved(res) => {
                        let env = ControlEnvelope {
                            payload: Some(control_envelope::Payload::ControlHandoffResult(
                                proto::ControlHandoffResult {
                                    request_id: res.request_id,
                                    approved: res.approved,
                                    new_controller_session_id: res.new_controller_session_id,
                                    new_controller_name: res.new_controller_name,
                                    reason: res.reason,
                                },
                            )),
                        };
                        let mut w = tcp_tx.lock().await;
                        let _ = write_tcp_mux_frame(
                            &mut *w,
                            &TcpMuxFrame::new(
                                ChannelId::ControlSignaling,
                                Bytes::from(env.encode_to_vec()),
                            ),
                        )
                        .await;
                    }
                    crate::ControlArbiterEvent::BecameObserver => {
                        active_pad_count.store(0, Ordering::Release);
                        // The arbiter already released this session's virtual gamepads.
                        // Also restore privacy black screen, virtual camera ownership, and speaker mute
                        // because an observer can no longer send control messages to turn them off.
                        let mixer = shared.admin_state.vmic_mixer.clone();
                        let _ =
                            tokio::task::spawn_blocking(move || mixer.remove_session(session_id))
                                .await;
                        if shared
                            .admin_state
                            .vcam_owner_session_id
                            .compare_exchange(session_id, 0, Ordering::AcqRel, Ordering::Acquire)
                            .is_ok()
                        {
                            let vcam = shared.virtual_camera.clone();
                            let _ = tokio::task::spawn_blocking(move || vcam.stop()).await;
                        }
                        if privacy_engaged {
                            privacy_engaged = false;
                            let priv_be = shared.privacy.clone();
                            let _ = tokio::task::spawn_blocking(move || priv_be.restore()).await;
                        }
                        if let Some(guard) = speaker_mute_guard.take() {
                            let _ = tokio::task::spawn_blocking(move || guard.restore()).await;
                        }
                    }
                    crate::ControlArbiterEvent::BecameController => {
                        cursor_hysteresis.reset();
                        cursor_probe_inflight = None;
                    }
                }
            }
            Ok(cfg_ev) = media_cfg_rx.recv() => {
                let upd = match cfg_ev {
                    SharedStreamConfigEvent::Video {
                        stream_id,
                        target_sessions,
                        config,
                    } => {
                        if stream_id == 0
                            && active_media_streams.contains_key(&0)
                            && (target_sessions.is_empty() || target_sessions.contains(&session_id))
                        {
                            active_video_cfg = Some(config.clone());
                            Some(proto::ActiveStreamConfigUpdate {
                                video: Some(video_cfg_to_proto(&config)),
                                audio: None,
                            })
                        } else {
                            None
                        }
                    }
                    SharedStreamConfigEvent::Audio { config } => {
                        if active_audio.is_some() {
                            Some(proto::ActiveStreamConfigUpdate {
                                video: None,
                                audio: Some(audio_cfg_to_proto(&config)),
                            })
                        } else {
                            None
                        }
                    }
                };
                if let Some(upd) = upd {
                    let env = ControlEnvelope {
                        payload: Some(control_envelope::Payload::ActiveStreamConfig(upd)),
                    };
                    let mut w = tcp_tx.lock().await;
                    let _ = write_tcp_mux_frame(
                        &mut *w,
                        &TcpMuxFrame::new(
                            ChannelId::ControlSignaling,
                            Bytes::from(env.encode_to_vec()),
                        ),
                    )
                    .await;
                }
            }
            _ = cursor_probe_tick.tick(), if negotiated_cursor_capture_state && cursor_probe_inflight.is_none() && shared.admin_state.control_arbiter.is_controller(session_id) => {
                // Back off cursor polling from 50ms -> 300ms when keyboard & mouse have been idle >= 2s.
                let now_ms = input_activity_epoch.elapsed().as_millis().max(1) as u64;
                let last_act = last_key_activity_ms
                    .load(Ordering::Relaxed)
                    .max(last_mouse_activity_ms.load(Ordering::Relaxed));
                if now_ms.saturating_sub(last_act) >= 2000 {
                    cursor_idle_skip = cursor_idle_skip.wrapping_add(1);
                    if !cursor_idle_skip.is_multiple_of(6) {
                        continue;
                    }
                } else {
                    cursor_idle_skip = 0;
                }
                // Run OS cursor probe off the Tokio worker pool (`spawn_blocking`, max 1 in-flight)
                // so a slow XWayland/Win32/AppKit query can NEVER stall TCP control signaling.
                let input_ref = shared.input.clone();
                let (tx, rx) = tokio::sync::oneshot::channel();
                cursor_probe_inflight = Some(rx);
                tokio::task::spawn_blocking(move || {
                    let _ = tx.send(input_ref.query_cursor_capture_state());
                });
            }
            probe_res = async {
                match cursor_probe_inflight.as_mut() {
                    Some(rx) => rx.await,
                    None => std::future::pending().await,
                }
            } => {
                cursor_probe_inflight = None;
                if negotiated_cursor_capture_state
                    && shared.admin_state.control_arbiter.is_controller(session_id)
                    && let Ok(Some(raw_snap)) = probe_res
                {
                    let now_ms = input_activity_epoch.elapsed().as_millis().max(1) as u64;
                    let key_ms = last_key_activity_ms.load(Ordering::Relaxed);
                    let mouse_ms = last_mouse_activity_ms.load(Ordering::Relaxed);
                    if let Some(snap) = cursor_hysteresis.observe(raw_snap, now_ms, key_ms, mouse_ms) {
                        let env = ControlEnvelope {
                            payload: Some(control_envelope::Payload::CursorCaptureState(
                                proto::CursorCaptureState {
                                    pointer_locked_or_hidden: snap.pointer_locked_or_hidden,
                                    cursor_visible: snap.cursor_visible,
                                    cursor_confined: snap.cursor_confined,
                                },
                            )),
                        };
                        let mut w = tcp_tx.lock().await;
                        let _ = write_tcp_mux_frame(
                            &mut *w,
                            &TcpMuxFrame::new(
                                ChannelId::ControlSignaling,
                                Bytes::from(env.encode_to_vec()),
                            ),
                        )
                        .await;
                    }
                }
            }
            Some(admin_chat) = chat_rx.recv() => {
                let env = ControlEnvelope {
                    payload: Some(control_envelope::Payload::ChatMessage(proto::ChatMessage {
                        message_id: admin_chat.message_id,
                        sender_name: admin_chat.sender_name,
                        from_host: admin_chat.from_host,
                        text: admin_chat.text,
                        timestamp_unix: admin_chat.timestamp_unix,
                    })),
                };
                let mut w = tcp_tx.lock().await;
                let _ = write_tcp_mux_frame(
                    &mut *w,
                    &TcpMuxFrame::new(
                        ChannelId::ControlSignaling,
                        Bytes::from(env.encode_to_vec()),
                    ),
                )
                .await;
            }
            // Consume both sources directly. A full folder queue must not drop an admin push.
            Some((file_path, relative_dir, total_bytes, digest)) = async {
                tokio::select! {
                    Some((path, size, digest)) = file_send_rx.recv() => Some((path, String::new(), size, digest)),
                    item = browser_download_rx.recv() => item,
                }
            } => {
                // Host -> Client bidirectional rate-limited file push capped by `host_file_send_sem` (H-4 & L-5)
                let hset = shared.admin_state.settings.read().unwrap().clone();
                let perms = *permissions_rx.borrow();
                if hset.file_transfer_enabled && perms.can_file_transfer() {
                    let tx_clone = tcp_tx.clone();
                    let pending_clone = pending_host_file_offers.clone();
                    let receipts = push_receipts.clone();
                    let dl_perms_rx = permissions_rx.clone();
                    let dl_admin_state = shared.admin_state.clone();
                    let dl_session_abort = session_abort_flag.clone();
                    let host_rate_mbps = hset.file_rate_limit_mbps.clamp(5, 100);
                    let audit_clone = shared.admin_state.audit_log.clone();
                    let cname = client_display_name.clone();
                    let cid_str = client_node_id.to_string();
                    let paddr = peer_addr.to_string();
                    let llabel = link_label.to_owned();
                    let next_tid = next_host_transfer_id.clone();
                    let send_sem = host_file_send_sem.clone();
                    tokio::spawn(async move {
                        let Ok(_send_permit) = send_sem.acquire_owned().await else {
                            return;
                        };
                        let tid = next_tid.fetch_add(1, Ordering::Relaxed);
                        if dl_session_abort.load(Ordering::Acquire) { return; }
                        let (receipt_tx, mut receipt_rx) = tokio::sync::oneshot::channel();
                        receipts.lock().unwrap().insert(tid, receipt_tx);
                        struct Cleanup(PushReceipts, u64);
                        impl Drop for Cleanup {
                            fn drop(&mut self) {
                                self.0.lock().unwrap().remove(&self.1);
                            }
                        }
                        let _cleanup = Cleanup(receipts, tid);
                        let cancel = |reason: &'static str| async {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::FileCancel(
                                    proto::FileTransferCancel { transfer_id: tid, reason: reason.into() },
                                )),
                            };
                            let mut w = tx_clone.lock().await;
                            let _ = write_tcp_mux_frame(
                                &mut *w, &TcpMuxFrame::new(ChannelId::FileTransfer, Bytes::from(env.encode_to_vec())),
                            ).await;
                        };
                        let fname = file_path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("file.bin")
                            .to_owned();
                        let (accept_tx, accept_rx) =
                            tokio::sync::oneshot::channel::<(bool, u32, u64)>();
                        pending_clone
                            .lock()
                            .unwrap()
                            .insert(tid, (file_path.clone(), accept_tx));

                        let offer = ControlEnvelope {
                            payload: Some(control_envelope::Payload::FileOffer(
                                proto::FileTransferOffer {
                                    transfer_id: tid,
                                    filename: fname.clone(),
                                    total_bytes,
                                    sha256: Bytes::copy_from_slice(&digest),
                                    from_host: true,
                                    resume_offset: 0,
                                    relative_dir,
                                },
                            )),
                        };
                        {
                            let mut w = tx_clone.lock().await;
                            if write_tcp_mux_frame(
                                &mut *w,
                                &TcpMuxFrame::new(
                                    ChannelId::FileTransfer,
                                    Bytes::from(offer.encode_to_vec()),
                                ),
                            )
                            .await
                            .is_err()
                            {
                                pending_clone.lock().unwrap().remove(&tid);
                                return;
                            }
                        }

                        let (accepted, client_rate, resume_off) = match tokio::time::timeout(
                            prismlink_media_common::file_transfer::FILE_OFFER_TIMEOUT, accept_rx,
                        ).await {
                            Ok(Ok(reply)) => reply,
                            Ok(Err(_)) => return, // cancelled or disconnected
                            Err(_) => {
                                pending_clone.lock().unwrap().remove(&tid);
                                cancel("file offer expired").await;
                                return;
                            }
                        };
                        if !accepted {
                            return;
                        }
                        let eff_rate = if client_rate > 0 {
                            host_rate_mbps.min(client_rate).clamp(5, 100)
                        } else {
                            host_rate_mbps
                        };
                        let mut pacer = FileRatePacer::new_mb_per_sec(eff_rate);
                        let Ok(mut f) = tokio::fs::File::open(&file_path).await else {
                            cancel("source file unavailable").await;
                            return;
                        };
                        let mut offset = resume_off;
                        if offset > total_bytes || (offset > 0 && tokio::io::AsyncSeekExt::seek(
                            &mut f, std::io::SeekFrom::Start(offset),
                        ).await.is_err()) {
                            cancel("source file cannot resume").await;
                            return;
                        }
                        let mut buf = vec![0u8; FILE_TRANSFER_CHUNK_BYTES];
                        loop {
                            if dl_session_abort.load(Ordering::Acquire) || !matches!(
                                receipt_rx.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)
                            ) {
                                return;
                            }
                            let n = match tokio::io::AsyncReadExt::read(&mut f, &mut buf).await {
                                Ok(n) => n,
                                Err(_) => {
                                    cancel("source file read failed").await;
                                    return;
                                }
                            };
                            if (n == 0 && offset < total_bytes) || offset + n as u64 > total_bytes {
                                cancel("source file size changed").await;
                                return;
                            }
                            let wait = pacer.reserve(n, Instant::now());
                            if !wait.is_zero() {
                                tokio::time::sleep(wait).await;
                            }
                            let is_last = offset + n as u64 == total_bytes;
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::FileChunk(
                                    proto::FileTransferChunk {
                                        transfer_id: tid,
                                        offset,
                                        data: Bytes::copy_from_slice(&buf[..n]),
                                        is_last,
                                    },
                                )),
                            };
                            {
                                let mut w = tx_clone.lock().await;
                                if dl_session_abort.load(Ordering::Acquire) || !matches!(
                                    receipt_rx.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Empty)
                                ) { return; }
                                if !dl_perms_rx.borrow().can_file_transfer() ||
                                    !dl_admin_state.settings.read().unwrap().file_transfer_enabled {
                                    drop(w);
                                    cancel("file transfer revoked by host policy").await;
                                    return;
                                }
                                if write_tcp_mux_frame(
                                    &mut *w, &TcpMuxFrame::new(ChannelId::FileTransfer, Bytes::from(env.encode_to_vec())),
                                ).await.is_err() {
                                    return;
                                }
                            }
                            offset += n as u64;
                            if is_last {
                                break;
                            }
                        }
                        // Only the receiver can confirm the final digest and disk write.
                        if matches!(tokio::time::timeout(Duration::from_secs(30), receipt_rx).await, Ok(Ok(true))) {
                            audit_clone.record(
                                "file_transfer",
                                cname,
                                cid_str,
                                paddr,
                                llabel,
                                format!(
                                    "host->client sent {fname} ({total_bytes}B @ {eff_rate}MB/s, resume={resume_off})"
                                ),
                            );
                        }
                    });
                }
            }
            frame_res = tcp_mux_reader.next_frame() => {
                let Ok(frame) = frame_res else { break };
                if frame.channel != ChannelId::ControlSignaling
                    && frame.channel != ChannelId::Clipboard
                    && frame.channel != ChannelId::VirtualDisplay
                    && frame.channel != ChannelId::FileTransfer
                {
                    continue;
                }
                let Ok(env) = ControlEnvelope::decode(frame.payload.as_ref()) else {
                    continue;
                };
                match env.payload {
                    Some(control_envelope::Payload::StartStream(req)) => {
                        stop_all_media_streams_async(
                            session_id,
                            &shared.media_hub,
                            &shared.webrtc,
                            &mut active_media_streams,
                        )
                        .await;
                        stop_active_audio_async(session_id, &shared.media_hub, &mut active_audio)
                            .await;
                        {
                            let mixer = shared.admin_state.vmic_mixer.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                mixer.remove_session(session_id);
                            })
                            .await;
                        }
                        if privacy_engaged {
                            shared.privacy.restore();
                            privacy_engaged = false;
                        }
                        // Make repeated StartStream idempotent: clean up prior hooks & virtual displays first (R2-M4).
                        if let Some((prev_ctx, prev_app_undo, prev_app_cwd, prev_global_undo)) =
                            active_hook_ctx.take()
                        {
                            if let Some(ref u) = prev_app_undo {
                                let _ = run_lifecycle_hook(
                                    "app_undo",
                                    u,
                                    prev_app_cwd.as_deref(),
                                    &prev_ctx,
                                )
                                .await;
                            }
                            if let Some(ref gu) = prev_global_undo {
                                let _ = run_lifecycle_hook("global_undo", gu, None, &prev_ctx).await;
                            }
                        }
                        for vd_id in active_virtual_display_ids.drain(..) {
                            let _ = shared.virtual_display.destroy_virtual_display(vd_id);
                        }
                        active_override_factory = None;
                        let perms = *permissions_rx.borrow();
                        let hset = shared.admin_state.settings.read().unwrap().clone();
                        // Store client's clipboard & voice preferences WITHOUT freezing on observer
                        // `view_only` state; `permissions_rx` gates live actions dynamically so
                        // observer -> controller promotion works immediately without reconnecting!
                        clipboard_sync_enabled.store(req.enable_clipboard_sync, Ordering::Release);
                        client_wants_voice_uplink.store(req.enable_voice_uplink, Ordering::Release);
                        clipboard_dir_mode.store(req.clipboard_direction as u8, Ordering::Release);
                        clip_engine
                            .lock()
                            .unwrap()
                            .set_max_item_bytes((hset.clipboard_max_mb.clamp(1, 256) as usize) * 1024 * 1024);
                        abr_enabled.store(req.abr_enabled, Ordering::Release);

                        // Engage host speaker mute guard only when session can mutate Host state (H-4)
                        if perms.can_mutate_host_state()
                            && (req.mute_host_speakers || hset.mute_host_on_connect)
                            && speaker_mute_guard.is_none()
                        {
                            speaker_mute_guard =
                                tokio::task::spawn_blocking(HostSpeakerMuteGuard::engage)
                                    .await
                                    .ok();
                        }

                        // Strict per-device bidirectional lock-screen auto-unlock:
                        // requires BOTH Host per-device `AuthorizedClient.allow_auto_unlock`
                        // AND Client per-host `request_auto_unlock`, plus already-paired trust
                        // and full keyboard/mouse control.
                        let device_allows_auto_unlock = shared
                            .pairing
                            .lock()
                            .unwrap()
                            .current_client(&client_node_id)
                            .is_some_and(|c| c.allow_auto_unlock);
                        if !did_auto_unlock
                            && should_auto_unlock_session(
                                device_allows_auto_unlock,
                                req.request_auto_unlock,
                                auth_already_paired,
                                perms,
                            )
                        {
                            did_auto_unlock = true;
                            let unlocker = shared.session_unlocker.clone();
                            let audit_log = shared.admin_state.audit_log.clone();
                            let audit_client = client_display_name.clone();
                            let audit_node = client_node_id.to_string();
                            let audit_peer = peer_addr.to_string();
                            let audit_link = link_label.to_owned();
                            tokio::spawn(async move {
                                match tokio::task::spawn_blocking(move || {
                                    unlocker.unlock_active_session()
                                })
                                .await
                                {
                                    Ok(Ok(true)) => {
                                        info!(
                                            client = %audit_client,
                                            peer = %audit_peer,
                                            "Auto-unlocked Host lock screen for trusted paired session"
                                        );
                                        audit_log.record(
                                            "session_auto_unlocked",
                                            audit_client,
                                            audit_node,
                                            audit_peer,
                                            audit_link,
                                            "unlocked active graphical session via mutual auto_unlock_on_connect",
                                        );
                                    }
                                    Ok(Ok(false)) => {
                                        debug!("auto_unlock_on_connect: session already unlocked or no-op");
                                    }
                                    Ok(Err(e)) => {
                                        warn!(error = %e, "auto_unlock_on_connect failed");
                                    }
                                    Err(e) => {
                                        warn!(error = %e, "auto_unlock_on_connect worker panicked");
                                    }
                                }
                            });
                        }

                        // Apply Prep Command / detached App launch hooks only when session can mutate Host state (H-4)
                        let profile = active_profile_state.read().unwrap().clone();
                        let video_cfg = video_cfg_from_proto(req.video.as_ref(), &profile);
                        abr_state
                            .lock()
                            .unwrap()
                            .set_target_bitrate_kbps(video_cfg.target_bitrate_kbps);
                        let requested_app_id = if req.app_id.trim().is_empty() {
                            "desktop"
                        } else {
                            req.app_id.trim()
                        };
                        let matched_app = if perms.can_mutate_host_state() {
                            hset.apps.iter().find(|a| a.id == requested_app_id).cloned()
                        } else {
                            None
                        };
                        // Only pass validated catalog app_id into hook environment (never untrusted raw input).
                        let safe_app_id = matched_app
                            .as_ref()
                            .map(|a| a.id.clone())
                            .unwrap_or_else(|| "desktop".to_owned());
                        let hook_ctx = HookContext {
                            client_name: client_display_name.clone(),
                            app_id: safe_app_id,
                            width: video_cfg.width,
                            height: video_cfg.height,
                            fps: video_cfg.fps,
                        };
                        if perms.can_mutate_host_state() {
                            if let Some(ref gprep) = hset.global_prep_cmd {
                                let res =
                                    run_lifecycle_hook("global_prep", gprep, None, &hook_ctx).await;
                                shared.admin_state.audit_log.record(
                                    "hook_executed",
                                    &client_display_name,
                                    client_node_id.to_string(),
                                    peer_addr.to_string(),
                                    link_label,
                                    res.detail,
                                );
                            }
                            if let Some(ref app) = matched_app {
                                if let Some(ref aprep) = app.prep_cmd {
                                    let res = run_lifecycle_hook(
                                        "app_prep",
                                        aprep,
                                        app.working_dir.as_deref(),
                                        &hook_ctx,
                                    )
                                    .await;
                                    shared.admin_state.audit_log.record(
                                        "hook_executed",
                                        &client_display_name,
                                        client_node_id.to_string(),
                                        peer_addr.to_string(),
                                        link_label,
                                        res.detail,
                                    );
                                }
                                if let Some(ref launch) = app.launch_cmd {
                                    if let Some(prev_pgid) = launched_app_pgid.take()
                                        && quit_app_on_disconnect
                                    {
                                        terminate_launched_app_group(prev_pgid);
                                    }
                                    // Detached spawn so foreground games/apps are never killed after 15s!
                                    let res = spawn_detached_app_launch(
                                        launch,
                                        app.working_dir.as_deref(),
                                        &hook_ctx,
                                    );
                                    launched_app_pgid = res.spawned_pid;
                                    quit_app_on_disconnect = req.quit_app_on_disconnect;
                                    shared.admin_state.audit_log.record(
                                        "hook_executed",
                                        &client_display_name,
                                        client_node_id.to_string(),
                                        peer_addr.to_string(),
                                        link_label,
                                        res.detail,
                                    );
                                }
                            }
                            active_hook_ctx = Some((
                                hook_ctx,
                                matched_app.as_ref().and_then(|a| a.undo_cmd.clone()),
                                matched_app.and_then(|a| a.working_dir),
                                hset.global_undo_cmd.clone(),
                            ));

                            // Privacy black-screen mode (hardware DPMS + optional EVIOCGRAB) and/or
                            // auto-created virtual display when `virtual_display_enabled` or `privacy_black_screen` is on.
                            if hset.privacy_black_screen && shared.privacy.is_supported() {
                                let priv_be = shared.privacy.clone();
                                let lock_in = hset.privacy_lock_physical_input;
                                match tokio::task::spawn_blocking(move || {
                                    priv_be.set_privacy_mode(true, lock_in)
                                })
                                .await
                                {
                                    Ok(Ok(_)) => {
                                        privacy_engaged = true;
                                    }
                                    Ok(Err(e)) => {
                                        warn!(error = %e, "Host privacy backend activation failed");
                                    }
                                    Err(e) => {
                                        warn!(error = %e, "Host privacy task failed");
                                    }
                                }
                            }
                            if (hset.privacy_black_screen || hset.virtual_display_enabled)
                                && active_override_factory.is_none()
                                && shared.virtual_display.is_supported()
                            {
                                let vd_be = shared.virtual_display.clone();
                                let spec = if hset.virtual_display_enabled {
                                    VirtualDisplaySpec {
                                        width: hset.virtual_display_width.clamp(640, 7680),
                                        height: hset.virtual_display_height.clamp(480, 4320),
                                        refresh_mhz: hset
                                            .virtual_display_refresh_hz
                                            .clamp(30, 240)
                                            .saturating_mul(1000),
                                        hdr: hset.virtual_display_hdr
                                            || video_cfg.color_space == ColorSpace::Bt2020Hdr10,
                                    }
                                } else {
                                    VirtualDisplaySpec {
                                        width: video_cfg.width,
                                        height: video_cfg.height,
                                        refresh_mhz: video_cfg.fps.saturating_mul(1000),
                                        hdr: video_cfg.color_space == ColorSpace::Bt2020Hdr10,
                                    }
                                };
                                if let Ok(Ok(created)) = tokio::task::spawn_blocking(move || {
                                    vd_be.create_virtual_display(spec)
                                })
                                .await
                                {
                                    active_virtual_display_ids.push(created.display.display_id);
                                    active_override_factory = created.override_video_factory;
                                    let vd_resp = ControlEnvelope {
                                        payload: Some(
                                            control_envelope::Payload::VirtualDisplayResponse(
                                                proto::VirtualDisplayResponse {
                                                    created: true,
                                                    display_id: created.display.display_id,
                                                    name: created.display.name.clone(),
                                                    width: created.display.width,
                                                    height: created.display.height,
                                                    refresh_mhz: created.display.refresh_mhz,
                                                },
                                            ),
                                        ),
                                    };
                                    {
                                        let mut w = tcp_tx.lock().await;
                                        let _ = write_tcp_mux_frame(
                                            &mut *w,
                                            &TcpMuxFrame::new(
                                                ChannelId::VirtualDisplay,
                                                Bytes::from(vd_resp.encode_to_vec()),
                                            ),
                                        )
                                        .await;
                                    }
                                }
                            }

                            // Optional camera uplink activation
                            if req.enable_camera_uplink && hset.virtual_camera_enabled {
                                shared
                                    .admin_state
                                    .vcam_owner_session_id
                                    .store(session_id, Ordering::Release);
                                let vcam = shared.virtual_camera.clone();
                                let _ = tokio::task::spawn_blocking(move || vcam.start(1280, 720, 30))
                                    .await;
                            }
                        }

                        let factory = active_override_factory
                            .clone()
                            .or_else(|| {
                                shared
                                    .admin_state
                                    .active_virtual_display
                                    .lock()
                                    .unwrap()
                                    .as_ref()
                                    .filter(|vd| vd.display.display_id == video_cfg.display_id)
                                    .and_then(|vd| vd.override_video_factory.clone())
                            })
                            .unwrap_or_else(|| shared.video_factory.clone());
                        let mut active_audio_proto: Option<proto::AudioStreamConfig> = None;
                        let mut active_video_proto: Option<proto::VideoStreamConfig> = None;
                        let max_video_streams = hset.max_video_streams.clamp(1, 4) as usize;
                        match shared.media_hub.subscribe_video_with_cap(
                            session_id,
                            0,
                            video_cfg,
                            factory,
                            shared.webrtc.clone(),
                            max_video_streams,
                        ) {
                            Ok((pkt_rx, actual_vcfg, _started_new)) => {
                                active_video_cfg = Some(actual_vcfg.clone());
                                active_video_proto = Some(video_cfg_to_proto(&actual_vcfg));
                                let pacer = spawn_udp_video_pacer(
                                    pkt_rx,
                                    wire_frames[0].clone(),
                                    shared.udp_sock.clone(),
                                    peer_udp_addr.clone(),
                                    tx_cipher.clone(),
                                    active_profile_state.clone(),
                                    abr_state.clone(),
                                    tcp_tx.clone(),
                                );
                                active_media_streams.insert(0, pacer);
                            }
                            Err(e) => {
                                warn!(error = %e, "failed to subscribe to shared video stream 0");
                            }
                        }
                        if shared.audio_enabled {
                            let mut audio_cfg = audio_cfg_from_proto(req.audio.as_ref(), &profile);
                            audio_cfg.preferred_device = hset.preferred_audio_device.clone();
                            if let Some((opus_rx, actual_acfg)) = shared.media_hub.subscribe_audio(
                                session_id,
                                audio_cfg,
                                shared.audio.clone(),
                                shared.webrtc.clone(),
                            ) {
                                active_audio_proto = Some(audio_cfg_to_proto(&actual_acfg));
                                active_audio = Some(spawn_audio_sender_task(
                                    opus_rx,
                                    shared.udp_sock.clone(),
                                    peer_udp_addr.clone(),
                                    tx_cipher.clone(),
                                ));
                            }
                            // Virtual mic is managed lazily by host-wide `SharedVirtualMicMixer`
                            // on the first authorized `VoiceUp` speech frame (never eagerly opened
                            // when the client is muted; safely mixes multiple controllers!).
                        }
                        if active_video_proto.is_some() || active_audio_proto.is_some() {
                            let sync_env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::ActiveStreamConfig(
                                    proto::ActiveStreamConfigUpdate {
                                        video: active_video_proto,
                                        audio: active_audio_proto,
                                    },
                                )),
                            };
                            let mut w = tcp_tx.lock().await;
                            let _ = write_tcp_mux_frame(
                                &mut *w,
                                &TcpMuxFrame::new(
                                    ChannelId::ControlSignaling,
                                    Bytes::from(sync_env.encode_to_vec()),
                                ),
                            )
                            .await;
                        }
                    }
                    Some(control_envelope::Payload::StopStream(stop_req)) => {
                        clean_stop_requested = true;
                        if !stop_req.reason.is_empty() {
                            disconnect_reason = stop_req.reason;
                        }
                        stop_all_media_streams_async(
                            session_id,
                            &shared.media_hub,
                            &shared.webrtc,
                            &mut active_media_streams,
                        )
                        .await;
                        stop_active_audio_async(session_id, &shared.media_hub, &mut active_audio)
                            .await;
                        {
                            let mixer = shared.admin_state.vmic_mixer.clone();
                            let _ = tokio::task::spawn_blocking(move || {
                                mixer.remove_session(session_id);
                            })
                            .await;
                        }
                        if shared
                            .admin_state
                            .vcam_owner_session_id
                            .compare_exchange(session_id, 0, Ordering::AcqRel, Ordering::Acquire)
                            .is_ok()
                        {
                            let vcam = shared.virtual_camera.clone();
                            let _ = tokio::task::spawn_blocking(move || vcam.stop()).await;
                        }
                        if privacy_engaged {
                            let priv_be = shared.privacy.clone();
                            let _ = tokio::task::spawn_blocking(move || priv_be.restore()).await;
                            privacy_engaged = false;
                        }
                        if let Some(guard) = speaker_mute_guard.take() {
                            let _ = tokio::task::spawn_blocking(move || guard.restore()).await;
                        }
                    }
                    Some(control_envelope::Payload::ReconfigureStream(req)) => {
                        let hset = shared.admin_state.settings.read().unwrap().clone();
                        let max_video_streams = hset.max_video_streams.clamp(1, 4) as usize;
                        let is_view_only = permissions_rx.borrow().view_only;
                        // When multi-stream video (`max_video_streams > 1`) is enabled, Observers
                        // are allowed to adjust their OWN video resolution/FPS/codec/bitrate on
                        // an independent profile slot without mutating host displays or audio.
                        if is_view_only && max_video_streams <= 1 {
                            debug!("ReconfigureStream blocked in view-only session (single-stream mode)");
                            continue;
                        }
                        abr_enabled.store(req.abr_enabled, Ordering::Release);
                        if !is_view_only {
                            clipboard_dir_mode.store(req.clipboard_direction as u8, Ordering::Release);
                        }
                        let profile = active_profile_state.read().unwrap().clone();
                        let mut video_cfg = video_cfg_from_proto(req.video.as_ref(), &profile);
                        if is_view_only {
                            // Keep observers pinned to their current display_id.
                            video_cfg.display_id =
                                active_video_cfg.as_ref().map(|c| c.display_id).unwrap_or(0);
                        }
                        abr_state
                            .lock()
                            .unwrap()
                            .set_target_bitrate_kbps(video_cfg.target_bitrate_kbps);
                        let only_bitrate_changed = active_video_cfg.as_ref().is_some_and(|prev| {
                            prev.display_id == video_cfg.display_id
                                && prev.width == video_cfg.width
                                && prev.height == video_cfg.height
                                && prev.fps == video_cfg.fps
                                && prev.codec == video_cfg.codec
                                && prev.chroma == video_cfg.chroma
                                && prev.color_space == video_cfg.color_space
                                && prev.constant_fps == video_cfg.constant_fps
                                && prev.static_frame_downclock == video_cfg.static_frame_downclock
                                && prev.intra_refresh == video_cfg.intra_refresh
                        });
                        let factory = active_override_factory
                            .clone()
                            .or_else(|| {
                                shared
                                    .admin_state
                                    .active_virtual_display
                                    .lock()
                                    .unwrap()
                                    .as_ref()
                                    .filter(|vd| vd.display.display_id == video_cfg.display_id)
                                    .and_then(|vd| vd.override_video_factory.clone())
                            })
                            .unwrap_or_else(|| shared.video_factory.clone());
                        let mut send_video_sync: Option<proto::VideoStreamConfig> = None;
                        if active_media_streams.contains_key(&0) {
                            if only_bitrate_changed {
                                active_video_cfg = Some(video_cfg.clone());
                                shared.media_hub.update_video_bitrate_for_session(
                                    session_id,
                                    0,
                                    video_cfg.target_bitrate_kbps,
                                );
                                shared.media_hub.request_video_idr_for_session(
                                    session_id,
                                    0,
                                    !is_view_only,
                                );
                            } else {
                                let hub = shared.media_hub.clone();
                                let webrtc = shared.webrtc.clone();
                                let res = tokio::task::spawn_blocking(move || {
                                    hub.reconfigure_video_for_session(
                                        session_id,
                                        0,
                                        video_cfg,
                                        factory,
                                        None,
                                        webrtc,
                                        max_video_streams,
                                    )
                                })
                                .await;
                                match res {
                                    Ok(Ok((Some(new_pkt_rx), actual_vcfg))) => {
                                        if let Some(old_pacer) = active_media_streams.remove(&0) {
                                            let _ = tokio::task::spawn_blocking(move || {
                                                old_pacer.stop();
                                            })
                                            .await;
                                        }
                                        active_video_cfg = Some(actual_vcfg.clone());
                                        send_video_sync = Some(video_cfg_to_proto(&actual_vcfg));
                                        let pacer = spawn_udp_video_pacer(
                                            new_pkt_rx,
                                            wire_frames[0].clone(),
                                            shared.udp_sock.clone(),
                                            peer_udp_addr.clone(),
                                            tx_cipher.clone(),
                                            active_profile_state.clone(),
                                            abr_state.clone(),
                                            tcp_tx.clone(),
                                        );
                                        active_media_streams.insert(0, pacer);
                                    }
                                    Ok(Ok((None, actual_vcfg))) => {
                                        active_video_cfg = Some(actual_vcfg);
                                    }
                                    Ok(Err(e)) => {
                                        warn!(error = %e, "failed to reconfigure video stream 0 for session");
                                    }
                                    Err(e) => {
                                        warn!(error = %e, "video reconfigure task join failed");
                                    }
                                }
                            }
                        } else if let Ok((pkt_rx, actual_vcfg, _)) =
                            shared.media_hub.subscribe_video_with_cap(
                                session_id,
                                0,
                                video_cfg,
                                factory,
                                shared.webrtc.clone(),
                                max_video_streams,
                            )
                        {
                            active_video_cfg = Some(actual_vcfg.clone());
                            send_video_sync = Some(video_cfg_to_proto(&actual_vcfg));
                            let pacer = spawn_udp_video_pacer(
                                pkt_rx,
                                wire_frames[0].clone(),
                                shared.udp_sock.clone(),
                                peer_udp_addr.clone(),
                                tx_cipher.clone(),
                                active_profile_state.clone(),
                                abr_state.clone(),
                                tcp_tx.clone(),
                            );
                            active_media_streams.insert(0, pacer);
                        }
                        if let Some(vproto) = send_video_sync {
                            let sync_env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::ActiveStreamConfig(
                                    proto::ActiveStreamConfigUpdate {
                                        video: Some(vproto),
                                        audio: None,
                                    },
                                )),
                            };
                            let mut w = tcp_tx.lock().await;
                            let _ = write_tcp_mux_frame(
                                &mut *w,
                                &TcpMuxFrame::new(
                                    ChannelId::ControlSignaling,
                                    Bytes::from(sync_env.encode_to_vec()),
                                ),
                            )
                            .await;
                        }
                        if !is_view_only && shared.audio_enabled && req.audio.is_some() {
                            stop_active_audio_async(
                                session_id,
                                &shared.media_hub,
                                &mut active_audio,
                            )
                            .await;
                            let mut audio_cfg = audio_cfg_from_proto(req.audio.as_ref(), &profile);
                            audio_cfg.preferred_device = hset.preferred_audio_device.clone();
                            if let Some((opus_rx, _)) = shared.media_hub.subscribe_audio(
                                session_id,
                                audio_cfg,
                                shared.audio.clone(),
                                shared.webrtc.clone(),
                            ) {
                                active_audio = Some(spawn_audio_sender_task(
                                    opus_rx,
                                    shared.udp_sock.clone(),
                                    peer_udp_addr.clone(),
                                    tx_cipher.clone(),
                                ));
                            }
                        }
                    }
                    Some(control_envelope::Payload::SwitchDisplay(sw)) => {
                        if permissions_rx.borrow().view_only {
                            debug!("SwitchDisplay blocked in view-only session");
                            continue;
                        }
                        info!(display_id = sw.display_id, "In-stream hot monitor switch requested");
                        let admin_vd_factory = shared
                            .admin_state
                            .active_virtual_display
                            .lock()
                            .unwrap()
                            .as_ref()
                            .filter(|vd| vd.display.display_id == sw.display_id)
                            .and_then(|vd| vd.override_video_factory.clone());
                        if let Some(vf) = admin_vd_factory {
                            active_override_factory = Some(vf);
                        } else if !active_virtual_display_ids.contains(&sw.display_id) {
                            active_override_factory = None;
                        }
                        let _ = shared.video_factory.select_display(sw.display_id);
                        let max_video_streams = shared
                            .admin_state
                            .settings
                            .read()
                            .unwrap()
                            .max_video_streams
                            .clamp(1, 4) as usize;
                        if let Some(mut vcfg) = active_video_cfg.clone() {
                            vcfg.display_id = sw.display_id;
                            let factory = active_override_factory
                                .clone()
                                .unwrap_or_else(|| shared.video_factory.clone());
                            let hub = shared.media_hub.clone();
                            let webrtc = shared.webrtc.clone();
                            if let Ok(Ok((new_q_opt, actual_vcfg))) =
                                tokio::task::spawn_blocking(move || {
                                    hub.reconfigure_video_for_session(
                                        session_id,
                                        0,
                                        vcfg,
                                        factory.clone(),
                                        Some(factory),
                                        webrtc,
                                        max_video_streams,
                                    )
                                })
                                .await
                            {
                                active_video_cfg = Some(actual_vcfg.clone());
                                if let Some(new_pkt_rx) = new_q_opt {
                                    if let Some(old_pacer) = active_media_streams.remove(&0) {
                                        let _ = tokio::task::spawn_blocking(move || {
                                            old_pacer.stop();
                                        })
                                        .await;
                                    }
                                    let pacer = spawn_udp_video_pacer(
                                        new_pkt_rx,
                                        wire_frames[0].clone(),
                                        shared.udp_sock.clone(),
                                        peer_udp_addr.clone(),
                                        tx_cipher.clone(),
                                        active_profile_state.clone(),
                                        abr_state.clone(),
                                        tcp_tx.clone(),
                                    );
                                    active_media_streams.insert(0, pacer);
                                    let sync_env = ControlEnvelope {
                                        payload: Some(
                                            control_envelope::Payload::ActiveStreamConfig(
                                                proto::ActiveStreamConfigUpdate {
                                                    video: Some(video_cfg_to_proto(&actual_vcfg)),
                                                    audio: None,
                                                },
                                            ),
                                        ),
                                    };
                                    let mut w = tcp_tx.lock().await;
                                    let _ = write_tcp_mux_frame(
                                        &mut *w,
                                        &TcpMuxFrame::new(
                                            ChannelId::ControlSignaling,
                                            Bytes::from(sync_env.encode_to_vec()),
                                        ),
                                    )
                                    .await;
                                }
                            }
                        }
                    }
                    Some(control_envelope::Payload::OpenDisplayStream(open_req)) => {
                        if permissions_rx.borrow().view_only {
                            debug!("OpenDisplayStream blocked in view-only session");
                            continue;
                        }
                        let sid = open_req.stream_id as u8;
                        if sid == 0 || usize::from(sid) >= MAX_CONCURRENT_VIDEO_STREAMS {
                            warn!(
                                stream_id = open_req.stream_id,
                                "OpenDisplayStream rejected: stream_id must be in 1..=3"
                            );
                        } else {
                            stop_media_stream_async(
                                session_id,
                                &shared.media_hub,
                                &shared.webrtc,
                                &mut active_media_streams,
                                sid,
                            )
                            .await;
                            let profile = active_profile_state.read().unwrap().clone();
                            let mut vcfg = video_cfg_from_proto(open_req.video.as_ref(), &profile);
                            vcfg.display_id = open_req.display_id;
                            let max_video_streams = shared
                                .admin_state
                                .settings
                                .read()
                                .unwrap()
                                .max_video_streams
                                .clamp(1, 4) as usize;
                            match shared.media_hub.subscribe_video_with_cap(
                                session_id,
                                sid,
                                vcfg,
                                shared.video_factory.clone(),
                                shared.webrtc.clone(),
                                max_video_streams,
                            ) {
                                Ok((pkt_rx, _, _)) => {
                                    shared
                                        .media_hub
                                        .request_video_idr_for_session(session_id, sid, true);
                                    let pacer = spawn_udp_video_pacer(
                                        pkt_rx,
                                        wire_frames[usize::from(sid)].clone(),
                                        shared.udp_sock.clone(),
                                        peer_udp_addr.clone(),
                                        tx_cipher.clone(),
                                        active_profile_state.clone(),
                                        abr_state.clone(),
                                        tcp_tx.clone(),
                                    );
                                    active_media_streams.insert(sid, pacer);
                                    info!(
                                        stream_id = sid,
                                        display_id = open_req.display_id,
                                        "Opened concurrent secondary display video stream"
                                    );
                                }
                                Err(e) => {
                                    warn!(
                                        stream_id = sid,
                                        display_id = open_req.display_id,
                                        error = %e,
                                        "Failed to open secondary display video stream"
                                    );
                                }
                            }
                        }
                    }
                    Some(control_envelope::Payload::CloseDisplayStream(close_req)) => {
                        let sid = close_req.stream_id as u8;
                        if sid >= 1 && usize::from(sid) < MAX_CONCURRENT_VIDEO_STREAMS {
                            stop_media_stream_async(
                                session_id,
                                &shared.media_hub,
                                &shared.webrtc,
                                &mut active_media_streams,
                                sid,
                            )
                            .await;
                            info!(stream_id = sid, "Closed concurrent secondary display video stream");
                        }
                    }
                    Some(control_envelope::Payload::PrivacyMode(priv_req)) => {
                        let perms = *permissions_rx.borrow();
                        let hset = shared.admin_state.settings.read().unwrap().clone();
                        let allowed = !perms.view_only && perms.allow_keyboard_mouse;
                        let supported = shared.privacy.is_supported();
                        let (actual_black, actual_lock, detail) = if !allowed {
                            (
                                privacy_engaged,
                                false,
                                "privacy mode blocked in view-only / restricted session".to_owned(),
                            )
                        } else if !priv_req.black_screen {
                            shared.privacy.restore();
                            privacy_engaged = false;
                            shared.admin_state.audit_log.record(
                                "privacy_mode",
                                &client_display_name,
                                client_node_id.to_string(),
                                peer_addr.to_string(),
                                link_label,
                                "restored",
                            );
                            (false, false, "restored".to_owned())
                        } else if !supported {
                            (
                                false,
                                false,
                                "privacy mode backend unavailable on this host".to_owned(),
                            )
                        } else {
                            let lock_input = priv_req.lock_physical_input
                                && hset.privacy_lock_physical_input;
                            let priv_be = shared.privacy.clone();
                            match tokio::task::spawn_blocking(move || {
                                priv_be.set_privacy_mode(true, lock_input)
                            })
                            .await
                            {
                                Ok(Ok(d)) => {
                                    privacy_engaged = true;
                                    shared.admin_state.audit_log.record(
                                        "privacy_mode",
                                        &client_display_name,
                                        client_node_id.to_string(),
                                        peer_addr.to_string(),
                                        link_label,
                                        format!("engaged ({d}) lock_input={lock_input}"),
                                    );
                                    (true, lock_input, d)
                                }
                                Ok(Err(e)) => {
                                    warn!(error = %e, "PrivacyMode request failed");
                                    (privacy_engaged, false, format!("failed: {e}"))
                                }
                                Err(e) => {
                                    warn!(error = %e, "PrivacyMode task failed");
                                    (privacy_engaged, false, format!("failed: {e}"))
                                }
                            }
                        };
                        let resp = ControlEnvelope {
                            payload: Some(control_envelope::Payload::PrivacyModeResponse(
                                proto::PrivacyModeResponse {
                                    black_screen: actual_black,
                                    lock_physical_input: actual_lock,
                                    supported,
                                    detail,
                                },
                            )),
                        };
                        let mut w = tcp_tx.lock().await;
                        let _ = write_tcp_mux_frame(
                            &mut *w,
                            &TcpMuxFrame::new(
                                ChannelId::ControlSignaling,
                                Bytes::from(resp.encode_to_vec()),
                            ),
                        )
                        .await;
                    }
                    Some(control_envelope::Payload::HostAudioMute(req)) => {
                        if !permissions_rx.borrow().can_mutate_host_state() {
                            debug!("HostAudioMute blocked in view-only session");
                            continue;
                        }
                        if let Some(mut g) = speaker_mute_guard.take() {
                            let muted = req.muted;
                            speaker_mute_guard = tokio::task::spawn_blocking(move || {
                                g.set_muted_live(muted);
                                g
                            })
                            .await
                            .ok();
                        } else if req.muted
                            && let Ok(mut g) = tokio::task::spawn_blocking(HostSpeakerMuteGuard::engage).await
                        {
                            let g = tokio::task::spawn_blocking(move || {
                                g.set_muted_live(true);
                                g
                            })
                            .await
                            .ok();
                            speaker_mute_guard = g;
                        }
                    }
                    Some(control_envelope::Payload::CameraUplinkConfig(cam)) => {
                        let perms = *permissions_rx.borrow();
                        let allowed = shared.admin_state.settings.read().unwrap().virtual_camera_enabled
                            && perms.can_mutate_host_state();
                        if !allowed {
                            debug!("CameraUplinkConfig blocked by host policy or view-only session");
                            continue;
                        }
                        let vcam = shared.virtual_camera.clone();
                        if cam.enabled {
                            if !shared.admin_state.try_claim_vcam(session_id) {
                                debug!(
                                    session_id = format_args!("0x{session_id:016x}"),
                                    "CameraUplinkConfig ignored: another active session owns the virtual camera"
                                );
                                continue;
                            }
                            let w = cam.width.clamp(320, 1920);
                            let h = cam.height.clamp(240, 1080);
                            let fps = cam.fps.clamp(10, 60);
                            match tokio::task::spawn_blocking(move || vcam.start(w, h, fps)).await {
                                Ok(Err(e)) => {
                                    let _ = shared.admin_state.vcam_owner_session_id.compare_exchange(
                                        session_id,
                                        0,
                                        Ordering::AcqRel,
                                        Ordering::Acquire,
                                    );
                                    warn!(error = %e, "Failed to start Host virtual camera");
                                }
                                Err(e) => {
                                    let _ = shared.admin_state.vcam_owner_session_id.compare_exchange(
                                        session_id,
                                        0,
                                        Ordering::AcqRel,
                                        Ordering::Acquire,
                                    );
                                    warn!(error = %e, "Virtual camera start task failed");
                                }
                                Ok(Ok(())) => {}
                            }
                        } else if shared
                            .admin_state
                            .vcam_owner_session_id
                            .compare_exchange(session_id, 0, Ordering::AcqRel, Ordering::Acquire)
                            .is_ok()
                        {
                            let _ = tokio::task::spawn_blocking(move || vcam.stop()).await;
                        }
                    }
                    Some(control_envelope::Payload::SpecialKey(sk)) => {
                        let perms = *permissions_rx.borrow();
                        if shared.admin_state.settings.read().unwrap().allow_keyboard_mouse
                            && perms.allow_keyboard_mouse
                            && !perms.view_only
                        {
                            shared.admin_state.control_arbiter.inject_special_key(session_id, SpecialKeyAction::try_from(sk.key).unwrap_or(SpecialKeyAction::Unspecified));
                        }
                    }
                    Some(control_envelope::Payload::RemotePower(pwr)) => {
                        let action = RemotePowerAction::try_from(pwr.action)
                            .unwrap_or(RemotePowerAction::Unspecified);
                        let perms = *permissions_rx.borrow();
                        let allow_power = shared
                            .admin_state
                            .settings
                            .read()
                            .unwrap()
                            .allow_remote_power
                            && perms.can_remote_power()
                            && shared.admin_state.control_arbiter.is_controller(session_id);
                        let (accepted, message) = if !allow_power {
                            (
                                false,
                                "remote power actions disabled by host policy (enable in /admin)"
                                    .to_owned(),
                            )
                        } else {
                            let act = action;
                            let dry = pwr.dry_run;
                            tokio::task::spawn_blocking(move || {
                                execute_remote_power_action(act, dry)
                            })
                            .await
                            .unwrap_or_else(|e| (false, format!("power task failed: {e}")))
                        };
                        shared.admin_state.audit_log.record(
                            "power_action",
                            &client_display_name,
                            client_node_id.to_string(),
                            peer_addr.to_string(),
                            link_label,
                            format!("{action:?} dry_run={} => {message}", pwr.dry_run),
                        );
                        let resp = ControlEnvelope {
                            payload: Some(control_envelope::Payload::RemotePowerResult(
                                proto::RemotePowerResult {
                                    accepted,
                                    message: message.clone(),
                                },
                            )),
                        };
                        {
                            let mut w = tcp_tx.lock().await;
                            let _ = write_tcp_mux_frame(
                                &mut *w,
                                &TcpMuxFrame::new(
                                    ChannelId::ControlSignaling,
                                    Bytes::from(resp.encode_to_vec()),
                                ),
                            )
                            .await;
                        }
                        if accepted
                            && !pwr.dry_run
                            && matches!(
                                action,
                                RemotePowerAction::Shutdown
                                    | RemotePowerAction::Restart
                                    | RemotePowerAction::Sleep
                            )
                        {
                            shared
                                .admin_state
                                .shutdown_kind
                                .store(crate::HostShutdownKind::OsPowerOff as u8, Ordering::Release);
                            let _ = shared.admin_state.shutdown_tx.send(true);
                        }
                    }
                    Some(control_envelope::Payload::FileOffer(offer)) => {
                        let hset = shared.admin_state.settings.read().unwrap().clone();
                        let perms = *permissions_rx.borrow();
                        let max_bytes = u64::from(hset.file_max_mb.clamp(1, 16_384)) * 1024 * 1024;
                        let mut sha = [0u8; 32];
                        let sha_ok = offer.sha256.len() == 32;
                        if sha_ok {
                            sha.copy_from_slice(&offer.sha256);
                        }
                        let (accepted, reason, accepted_resume_offset) = if !hset
                            .file_transfer_enabled
                            || !perms.can_file_transfer()
                        {
                            (
                                false,
                                if perms.view_only {
                                    "file upload blocked in view-only session".to_owned()
                                } else {
                                    "file transfer disabled by host policy".to_owned()
                                },
                                0,
                            )
                        } else if !sha_ok {
                            (false, "invalid sha256 digest length".to_owned(), 0)
                        } else if incoming_files.contains_key(&offer.transfer_id) {
                            (false, "duplicate active transfer_id".to_owned(), 0)
                        } else if incoming_files.len() >= MAX_CONCURRENT_INCOMING_FILES {
                            (false, "too many concurrent incoming file transfers".to_owned(), 0)
                        } else {
                            let fname = offer.filename.clone();
                            let tid = offer.transfer_id;
                            let total = offer.total_bytes;
                            let req_resume = offer.resume_offset;
                            let raw_rel_dir = offer.relative_dir.clone();
                            let fb_enabled = hset.file_browser_enabled;
                            let fb_root = hset.file_browser_root.clone();
                            let save_dir_str = hset.file_save_dir.clone();
                            let created = tokio::task::spawn_blocking(move || {
                                // Validate ALL upload subdirectories and filenames against root
                                // containment, symlinks, AND sensitive-path denylist (H-2).
                                let (base_dir, sub_rel_opt, safe_fname) =
                                    if let Some(browse_sub) = raw_rel_dir.strip_prefix("@browse:") {
                                        if !fb_enabled {
                                            return Err("file browser disabled by host policy".to_owned());
                                        }
                                        let fb = FileBrowserService::from_settings(
                                            fb_root.as_deref(),
                                            &save_dir_str,
                                            false,
                                        );
                                        fb.resolve_upload_target(browse_sub, &fname)?
                                    } else {
                                        let fb = FileBrowserService::new(
                                            PathBuf::from(&save_dir_str),
                                            false,
                                        );
                                        fb.resolve_upload_target(&raw_rel_dir, &fname)?
                                    };
                                IncomingFileReceiver::create_resumable(
                                    tid,
                                    &base_dir,
                                    sub_rel_opt.as_deref(),
                                    &safe_fname,
                                    total,
                                    sha,
                                    max_bytes,
                                    req_resume,
                                )
                            })
                            .await
                            .unwrap_or_else(|e| Err(format!("spawn_blocking failed: {e}")));
                            match created {
                                Ok((recv, acc_off)) => {
                                    incoming_files
                                        .insert(offer.transfer_id, Arc::new(Mutex::new(recv)));
                                    (true, "accepted".to_owned(), acc_off)
                                }
                                Err(err) => (false, err, 0),
                            }
                        };
                        let ack = ControlEnvelope {
                            payload: Some(control_envelope::Payload::FileAccept(
                                proto::FileTransferAccept {
                                    transfer_id: offer.transfer_id,
                                    accepted,
                                    reason,
                                    rate_limit_mbps: hset.file_rate_limit_mbps.clamp(5, 100),
                                    accepted_resume_offset,
                                },
                            )),
                        };
                        let mut w = tcp_tx.lock().await;
                        let _ = write_tcp_mux_frame(
                            &mut *w,
                            &TcpMuxFrame::new(
                                ChannelId::FileTransfer,
                                Bytes::from(ack.encode_to_vec()),
                            ),
                        )
                        .await;
                    }
                    Some(control_envelope::Payload::FileAccept(acc)) => {
                        if let Some((_path, tx)) =
                            pending_host_file_offers.lock().unwrap().remove(&acc.transfer_id)
                        {
                            let _ = tx.send((
                                acc.accepted,
                                acc.rate_limit_mbps,
                                acc.accepted_resume_offset,
                            ));
                        }
                    }
                    Some(control_envelope::Payload::FileChunk(chunk)) => {
                        let tid = chunk.transfer_id;
                        let mut early_err: Option<String> = None;
                        // Re-verify live file-transfer permission & view-only status on every chunk
                        // so revoking permissions mid-upload immediately aborts and deletes `.part` files!
                        let live_ft_allowed = permissions_rx.borrow().can_file_transfer()
                            && shared
                                .admin_state
                                .settings
                                .read()
                                .unwrap()
                                .file_transfer_enabled;
                        if !live_ft_allowed {
                            if let Some(recv_arc) = incoming_files.remove(&tid) {
                                recv_arc.lock().unwrap().discard_part();
                                early_err = Some(
                                    "file transfer permission revoked by host during upload"
                                        .to_owned(),
                                );
                            }
                        } else if let Some(recv_arc) = incoming_files.get(&tid).cloned() {
                            let offset = chunk.offset;
                            let data = chunk.data;
                            let write_res = tokio::task::spawn_blocking(move || {
                                recv_arc.lock().unwrap().write_chunk(offset, &data)
                            })
                            .await
                            .unwrap_or_else(|e| Err(format!("write task failed: {e}")));
                            if let Err(err) = write_res {
                                if let Some(failed_arc) = incoming_files.remove(&tid) {
                                    failed_arc.lock().unwrap().discard_part();
                                }
                                early_err = Some(err);
                            } else if chunk.is_last
                                && let Some(fin_arc) = incoming_files.remove(&tid)
                            {
                                // Offload SHA-256 verification + rename so large files never stall the TCP loop (M1).
                                let fin_tcp_tx = tcp_tx.clone();
                                let fin_admin = shared.admin_state.clone();
                                let fin_audit = shared.admin_state.audit_log.clone();
                                let fin_cname = client_display_name.clone();
                                let fin_cid = client_node_id.to_string();
                                let fin_peer = peer_addr.to_string();
                                let fin_link = link_label.to_owned();
                                tokio::spawn(async move {
                                    let fin_res = tokio::task::spawn_blocking(move || {
                                        let recv = Arc::try_unwrap(fin_arc)
                                            .map_err(|_| "file receiver still in use".to_owned())?
                                            .into_inner()
                                            .map_err(|_| "file receiver lock poisoned".to_owned())?;
                                        let expected_b = recv.expected_bytes();
                                        recv.finish().map(|saved| (saved, expected_b))
                                    })
                                    .await
                                    .unwrap_or_else(|e| Err(format!("finish task failed: {e}")));
                                    let (verified, saved_path, error) = match fin_res {
                                        Ok((saved, expected_b)) => {
                                            let file_name = saved
                                                .file_name()
                                                .map(|n| n.to_string_lossy().into_owned())
                                                .unwrap_or_else(|| saved.to_string_lossy().into_owned());
                                            let saved_str = saved.to_string_lossy().into_owned();
                                            fin_audit.record(
                                                "file_transfer",
                                                &fin_cname,
                                                fin_cid,
                                                fin_peer,
                                                fin_link,
                                                format!(
                                                    "client->host saved {saved_str} ({expected_b}B SHA-256 verified)"
                                                ),
                                            );
                                            fin_admin.emit_event_notification(
                                                crate::HostEventNotification::FileReceived {
                                                    sender_name: fin_cname.clone(),
                                                    file_name,
                                                    size_bytes: expected_b,
                                                },
                                            );
                                            (true, saved_str, String::new())
                                        }
                                        Err(err) => (false, String::new(), err),
                                    };
                                    let comp = ControlEnvelope {
                                        payload: Some(control_envelope::Payload::FileComplete(
                                            proto::FileTransferComplete {
                                                transfer_id: tid,
                                                verified,
                                                saved_path,
                                                error,
                                            },
                                        )),
                                    };
                                    let mut w = fin_tcp_tx.lock().await;
                                    let _ = write_tcp_mux_frame(
                                        &mut *w,
                                        &TcpMuxFrame::new(
                                            ChannelId::FileTransfer,
                                            Bytes::from(comp.encode_to_vec()),
                                        ),
                                    )
                                    .await;
                                });
                            }
                        }
                        if let Some(error) = early_err {
                            let comp = ControlEnvelope {
                                payload: Some(control_envelope::Payload::FileComplete(
                                    proto::FileTransferComplete {
                                        transfer_id: tid,
                                        verified: false,
                                        saved_path: String::new(),
                                        error,
                                    },
                                )),
                            };
                            let mut w = tcp_tx.lock().await;
                            let _ = write_tcp_mux_frame(
                                &mut *w,
                                &TcpMuxFrame::new(
                                    ChannelId::FileTransfer,
                                    Bytes::from(comp.encode_to_vec()),
                                ),
                            )
                            .await;
                        }
                    }
                    Some(control_envelope::Payload::FileComplete(done)) => {
                        if let Some(tx) = push_receipts.lock().unwrap().remove(&done.transfer_id) {
                            let _ = tx.send(done.verified);
                        }
                    }
                    Some(control_envelope::Payload::FileCancel(cancel)) => {
                        if let Some(recv_arc) = incoming_files.remove(&cancel.transfer_id) {
                            recv_arc.lock().unwrap().discard_part();
                        }
                        push_receipts.lock().unwrap().remove(&cancel.transfer_id);
                        pending_host_file_offers
                            .lock()
                            .unwrap()
                            .remove(&cancel.transfer_id);
                    }
                    Some(control_envelope::Payload::FileBrowserRequest(req)) => {
                        let hset = shared.admin_state.settings.read().unwrap().clone();
                        let perms = *permissions_rx.borrow();
                        let req_id = req.request_id;
                        let op = proto::FileBrowserOp::try_from(req.op)
                            .unwrap_or(proto::FileBrowserOp::Unspecified);
                        let mut resp = if !hset.file_transfer_enabled
                            || !hset.file_browser_enabled
                            || !perms.can_file_transfer()
                        {
                            proto::FileBrowserResponse {
                                request_id: req_id,
                                ok: false,
                                current_path: String::new(),
                                root_label: String::new(),
                                error: if perms.view_only {
                                    "file browser blocked in view-only session".into()
                                } else {
                                    "remote file browser disabled by host policy".into()
                                },
                                entries: Vec::new(),
                                op: op as i32,
                            }
                        } else {
                            let svc = FileBrowserService::from_settings(
                                hset.file_browser_root.as_deref(),
                                &hset.file_save_dir,
                                hset.allow_file_browser_delete,
                            );
                            let rel_path = req.path.clone();
                            match op {
                                proto::FileBrowserOp::List => {
                                    let res =
                                        tokio::task::spawn_blocking(move || svc.list_dir(&rel_path))
                                            .await
                                            .unwrap_or_else(|e| Err(format!("task failed: {e}")));
                                    match res {
                                        Ok(list) => proto::FileBrowserResponse {
                                            request_id: req_id,
                                            ok: true,
                                            current_path: list.current_path,
                                            root_label: list.root_label,
                                            error: String::new(),
                                            entries: list
                                                .entries
                                                .into_iter()
                                                .map(|e| proto::FileBrowserEntry {
                                                    name: e.name,
                                                    rel_path: e.rel_path,
                                                    is_dir: e.is_dir,
                                                    size_bytes: e.size_bytes,
                                                    modified_unix_secs: e.modified_unix_secs,
                                                })
                                                .collect(),
                                            op: op as i32,
                                        },
                                        Err(err) => proto::FileBrowserResponse {
                                            request_id: req_id,
                                            ok: false,
                                            current_path: String::new(),
                                            root_label: String::new(),
                                            error: err,
                                            entries: Vec::new(),
                                            op: op as i32,
                                        },
                                    }
                                }
                                proto::FileBrowserOp::Mkdir => {
                                    if perms.view_only {
                                        proto::FileBrowserResponse {
                                            request_id: req_id,
                                            ok: false,
                                            current_path: String::new(),
                                            root_label: String::new(),
                                            error: "mkdir blocked in view-only session".into(),
                                            entries: Vec::new(),
                                            op: op as i32,
                                        }
                                    } else {
                                        let res = tokio::task::spawn_blocking(move || {
                                            svc.mkdir(&rel_path)
                                        })
                                        .await
                                        .unwrap_or_else(|e| Err(format!("task failed: {e}")));
                                        match res {
                                            Ok(created) => proto::FileBrowserResponse {
                                                request_id: req_id,
                                                ok: true,
                                                current_path: created,
                                                root_label: String::new(),
                                                error: String::new(),
                                                entries: Vec::new(),
                                                op: op as i32,
                                            },
                                            Err(err) => proto::FileBrowserResponse {
                                                request_id: req_id,
                                                ok: false,
                                                current_path: String::new(),
                                                root_label: String::new(),
                                                error: err,
                                                entries: Vec::new(),
                                                op: op as i32,
                                            },
                                        }
                                    }
                                }
                                proto::FileBrowserOp::Delete => {
                                    if perms.view_only {
                                        proto::FileBrowserResponse {
                                            request_id: req_id,
                                            ok: false,
                                            current_path: String::new(),
                                            root_label: String::new(),
                                            error: "delete blocked in view-only session".into(),
                                            entries: Vec::new(),
                                            op: op as i32,
                                        }
                                    } else {
                                        let audit_path = rel_path.clone();
                                        let res = tokio::task::spawn_blocking(move || {
                                            svc.delete_entry(&rel_path)
                                        })
                                        .await
                                        .unwrap_or_else(|e| Err(format!("task failed: {e}")));
                                        match res {
                                            Ok(()) => {
                                                shared.admin_state.audit_log.record(
                                                    "file_browser_delete",
                                                    &client_display_name,
                                                    client_node_id.to_string(),
                                                    peer_addr.to_string(),
                                                    link_label,
                                                    format!("deleted {audit_path}"),
                                                );
                                                proto::FileBrowserResponse {
                                                    request_id: req_id,
                                                    ok: true,
                                                    current_path: String::new(),
                                                    root_label: String::new(),
                                                    error: String::new(),
                                                    entries: Vec::new(),
                                                    op: op as i32,
                                                }
                                            }
                                            Err(err) => proto::FileBrowserResponse {
                                                request_id: req_id,
                                                ok: false,
                                                current_path: String::new(),
                                                root_label: String::new(),
                                                error: err,
                                                entries: Vec::new(),
                                                op: op as i32,
                                            },
                                        }
                                    }
                                }
                                proto::FileBrowserOp::Download => {
                                    let max_bytes = u64::from(hset.file_max_mb.clamp(1, 16_384))
                                        * 1024
                                        * 1024;
                                    let dl_tx = browser_download_tx.clone();
                                    let res = tokio::task::spawn_blocking(move || {
                                        let items = svc.resolve_download_items(&rel_path)?;
                                        for (path, _rel_dir, sz) in &items {
                                            if *sz > max_bytes {
                                                return Err(format!(
                                                    "file {} ({sz}B) exceeds limit {max_bytes}B",
                                                    path.display()
                                                ));
                                            }
                                        }
                                        Ok::<Vec<(PathBuf, String, u64)>, String>(items)
                                    })
                                    .await
                                    .unwrap_or_else(|e| Err(format!("task failed: {e}")));
                                    match res {
                                        Ok(items) => {
                                            let queued = items.len();
                                            let hash_sem = browser_hash_sem.clone();
                                            let error_tx = tcp_tx.clone();
                                            let abort_flag = session_abort_flag.clone();
                                            let dl_perms_rx = permissions_rx.clone();
                                            let dl_admin_state = shared.admin_state.clone();
                                            tokio::spawn(async move {
                                                let Ok(_hash_permit) = hash_sem.acquire_owned().await else {
                                                    return;
                                                };
                                                for (path, rel_dir, sz) in items {
                                                    if abort_flag.load(Ordering::Acquire)
                                                        || !dl_perms_rx.borrow().can_file_transfer()
                                                        || !dl_admin_state
                                                            .settings
                                                            .read()
                                                            .unwrap()
                                                            .file_transfer_enabled
                                                    {
                                                        break;
                                                    }
                                                    let path_c = path.clone();
                                                    let Ok(Ok(digest)) = tokio::task::spawn_blocking(
                                                        move || prismlink_media_common::sha256_file(&path_c),
                                                    )
                                                    .await
                                                    else {
                                                        // The source can disappear after directory enumeration.
                                                        // Report it without abandoning the rest of the folder.
                                                        let name = path.file_name().unwrap_or_default().to_string_lossy();
                                                        let env = ControlEnvelope {
                                                            payload: Some(control_envelope::Payload::FileBrowserResponse(
                                                                proto::FileBrowserResponse {
                                                                    request_id: req_id,
                                                                    op: proto::FileBrowserOp::Download as i32,
                                                                    error: format!("source file unavailable: {name}"),
                                                                    ..Default::default()
                                                                },
                                                            )),
                                                        };
                                                        let mut w = error_tx.lock().await;
                                                        if write_tcp_mux_frame(
                                                            &mut *w, &TcpMuxFrame::new(ChannelId::FileTransfer, Bytes::from(env.encode_to_vec())),
                                                        ).await.is_err() {
                                                            break;
                                                        }
                                                        continue;
                                                    };
                                                    if abort_flag.load(Ordering::Acquire)
                                                        || dl_tx
                                                            .send((path, rel_dir, sz, digest))
                                                            .await
                                                            .is_err()
                                                    {
                                                        break;
                                                    }
                                                }
                                            });
                                            proto::FileBrowserResponse {
                                                request_id: req_id,
                                                ok: true,
                                                current_path: format!("queued {queued} file(s)"),
                                                root_label: String::new(),
                                                error: String::new(),
                                                entries: Vec::new(),
                                                op: op as i32,
                                            }
                                        }
                                        Err(err) => proto::FileBrowserResponse {
                                            request_id: req_id,
                                            ok: false,
                                            current_path: String::new(),
                                            root_label: String::new(),
                                            error: err,
                                            entries: Vec::new(),
                                            op: op as i32,
                                        },
                                    }
                                }
                                proto::FileBrowserOp::Unspecified => proto::FileBrowserResponse {
                                    request_id: req_id,
                                    ok: false,
                                    current_path: String::new(),
                                    root_label: String::new(),
                                    error: "unspecified file browser operation".into(),
                                    entries: Vec::new(),
                                    op: op as i32,
                                },
                            }
                        };
                        resp.op = op as i32;
                        let env = ControlEnvelope {
                            payload: Some(control_envelope::Payload::FileBrowserResponse(resp)),
                        };
                        let mut w = tcp_tx.lock().await;
                        let _ = write_tcp_mux_frame(
                            &mut *w,
                            &TcpMuxFrame::new(
                                ChannelId::FileTransfer,
                                Bytes::from(env.encode_to_vec()),
                            ),
                        )
                        .await;
                    }
                    Some(control_envelope::Payload::GamepadLifecycle(gp)) => {
                        let perms = *permissions_rx.borrow();
                        let (allow_gp_setting, emu_pref) = {
                            let s = shared.admin_state.settings.read().unwrap();
                            (s.allow_gamepad, s.gamepad_emulation.clone())
                        };
                        let allow_gp = allow_gp_setting && perms.allow_gamepad && !perms.view_only;
                        if gp.slot >= 4 { continue; }
                        let slot = gp.slot as u8;
                        if gp.attached {
                            let kind = match emu_pref.as_str() {
                                "xbox360" => GamepadKind::Xbox360,
                                "dualsense" => match proto::GamepadKindProto::try_from(gp.kind) {
                                    Ok(proto::GamepadKindProto::GamepadKindSwitchPro) => {
                                        GamepadKind::SwitchPro
                                    }
                                    _ => GamepadKind::DualSense,
                                },
                                _ => match proto::GamepadKindProto::try_from(gp.kind) {
                                    Ok(proto::GamepadKindProto::GamepadKindDualsense) => {
                                        GamepadKind::DualSense
                                    }
                                    Ok(proto::GamepadKindProto::GamepadKindSwitchPro) => {
                                        GamepadKind::SwitchPro
                                    }
                                    _ => GamepadKind::Xbox360,
                                },
                            };
                            requested_pads[slot as usize] = Some(kind);
                            if !allow_gp {
                                continue;
                            }
                            let arbiter = &shared.admin_state.control_arbiter;
                            match arbiter.attach_pad(session_id, slot, kind, &shared.gamepad) {
                                Ok(()) => {
                                    let count = arbiter.attached_pad_count(session_id);
                                    active_pad_count.store(count, Ordering::Release);
                                    if count > 0 {
                                        haptics_wake.notify_one();
                                    }
                                    info!(slot, ?kind, "Virtual gamepad attached");
                                }
                                Err(e) => {
                                    warn!(slot, ?kind, error = %e, "Failed to attach virtual gamepad");
                                }
                            }
                        } else {
                            requested_pads[slot as usize] = None;
                            let arbiter = &shared.admin_state.control_arbiter;
                            arbiter.detach_pad(session_id, slot);
                            active_pad_count
                                .store(arbiter.attached_pad_count(session_id), Ordering::Release);
                            info!(slot, "Virtual gamepad detached");
                        }
                    }
                    Some(control_envelope::Payload::RequestIdr(req)) => {
                        let is_ctrl = shared.admin_state.control_arbiter.is_controller(session_id);
                        debug!(stream_id = req.stream_id, is_ctrl, reason = %req.reason, "PLI/IDR requested by client");
                        if req.stream_id == 255 {
                            for &sid in active_media_streams.keys() {
                                shared
                                    .media_hub
                                    .request_video_idr_for_session(session_id, sid, is_ctrl);
                            }
                        } else if active_media_streams.contains_key(&(req.stream_id as u8)) {
                            shared.media_hub.request_video_idr_for_session(
                                session_id,
                                req.stream_id as u8,
                                is_ctrl,
                            );
                        }
                    }
                    Some(control_envelope::Payload::Telemetry(tel)) => {
                        let decision = abr_state.lock().unwrap().on_telemetry(NetworkTelemetry {
                            rtt_us: tel.rtt_us,
                            jitter_us: tel.jitter_us,
                            packet_loss_permille: tel.packet_loss_permille as u16,
                            unrecovered_frames: tel.unrecovered_frames,
                        });
                        if active_media_streams.contains_key(&0) {
                            let is_ctrl =
                                shared.admin_state.control_arbiter.is_controller(session_id);
                            // Controllers drive ABR on their slot; Observers also drive ABR when
                            // they own an independent multi-stream profile slot (never degrading
                            // another client on a shared slot!).
                            let can_drive_abr = is_ctrl
                                || shared.media_hub.is_sole_video_subscriber(session_id, 0);
                            if can_drive_abr && abr_enabled.load(Ordering::Acquire) {
                                shared.media_hub.update_video_bitrate_for_session(
                                    session_id,
                                    0,
                                    decision.target_bitrate_kbps,
                                );
                            }
                            if decision.request_idr {
                                shared
                                    .media_hub
                                    .request_video_idr_for_session(session_id, 0, is_ctrl);
                            }
                        }
                    }
                    Some(control_envelope::Payload::AsrTextInject(asr)) => {
                        let perms = *permissions_rx.borrow();
                        let is_controller = shared
                            .admin_state
                            .control_arbiter
                            .is_controller(session_id);
                        let allow_km = shared
                            .admin_state
                            .settings
                            .read()
                            .unwrap()
                            .allow_keyboard_mouse
                            && perms.allow_keyboard_mouse
                            && !perms.view_only
                            && is_controller;
                        if allow_km
                            && asr.commit_final
                            && !asr.utf8_text.is_empty()
                            && asr.utf8_text.len() <= 4096
                            && let Err(e) = shared.input.inject_utf8_text(&asr.utf8_text)
                        {
                            warn!(error = %e, "ASR UTF-8 text injection failed");
                        }
                    }
                    Some(control_envelope::Payload::ClipboardOffer(offer_proto)) => {
                        if shared
                            .daemon_clipboard_tracker
                            .as_ref()
                            .is_some_and(|t| t.is_peer_v2_active(client_node_id))
                        {
                            continue;
                        }
                        let hset = shared.admin_state.settings.read().unwrap().clone();
                        let perms = *permissions_rx.borrow();
                        let dir_allows_c2h = clipboard_dir_mode.load(Ordering::Acquire) != 2
                            && hset.clipboard_direction != "host_to_client"
                            && hset.clipboard_enabled
                            && perms.can_clipboard();
                        if dir_allows_c2h
                            && clipboard_sync_enabled.load(Ordering::Acquire)
                            && let Some(meta) = clipboard_offer_from_proto(offer_proto)
                        {
                            let accepted = clip_engine
                                .lock()
                                .unwrap()
                                .on_remote_offer(Instant::now(), meta.clone());
                            if accepted
                                && let Some(cb) = shared.clipboard.clone()
                                && let Ok(permit) = clip_offer_sem.clone().try_acquire_owned()
                            {
                                let fetcher = clip_lazy_fetcher.clone();
                                tokio::spawn(async move {
                                    let _permit = permit;
                                    if let Err(e) = cb.advertise_remote_offer(meta, fetcher).await {
                                        warn!(error = %e, "failed to advertise remote clipboard offer");
                                    }
                                });
                            }
                        }
                    }
                    Some(control_envelope::Payload::ClipboardFetchRequest(req)) => {
                        // Enforce Host clipboard policy & direction before returning Host clipboard contents (H-1)
                        let hset = shared.admin_state.settings.read().unwrap().clone();
                        let perms = *permissions_rx.borrow();
                        let dir_allows_h2c = hset.clipboard_enabled
                            && perms.can_clipboard()
                            && clipboard_sync_enabled.load(Ordering::Acquire)
                            && hset.clipboard_direction != "client_to_host"
                            && clipboard_dir_mode.load(Ordering::Acquire) != 1;
                        if !dir_allows_h2c {
                            let cancel = ControlEnvelope {
                                payload: Some(control_envelope::Payload::ClipboardFetchCancel(
                                    proto::ClipboardFetchCancel {
                                        offer_id: req.offer_id,
                                        reason: "host clipboard reading disabled by policy".into(),
                                    },
                                )),
                            };
                            let mut w = tcp_tx.lock().await;
                            let _ = write_tcp_mux_frame(
                                &mut *w,
                                &TcpMuxFrame::new(
                                    ChannelId::Clipboard,
                                    Bytes::from(cancel.encode_to_vec()),
                                ),
                            )
                            .await;
                        } else if let Some(cb) = shared.clipboard.clone() {
                            let Ok(fetch_permit) = clip_fetch_sem.clone().try_acquire_owned() else {
                                let cancel = ControlEnvelope {
                                    payload: Some(control_envelope::Payload::ClipboardFetchCancel(
                                        proto::ClipboardFetchCancel {
                                            offer_id: req.offer_id,
                                            reason: "too many concurrent clipboard fetches".into(),
                                        },
                                    )),
                                };
                                let mut w = tcp_tx.lock().await;
                                let _ = write_tcp_mux_frame(
                                    &mut *w,
                                    &TcpMuxFrame::new(
                                        ChannelId::Clipboard,
                                        Bytes::from(cancel.encode_to_vec()),
                                    ),
                                )
                                .await;
                                continue;
                            };
                            let tx = tcp_tx.clone();
                            let host_max_bytes =
                                (hset.clipboard_max_mb.clamp(1, 256) as usize) * 1024 * 1024;
                            let (max_chunk, max_bps, announced) = {
                                let eng = clip_engine.lock().unwrap();
                                let announced = eng.active_local_offer()
                                    .filter(|offer| offer.offer_id == req.offer_id)
                                    .cloned();
                                (eng.max_chunk_bytes(), eng.max_transfer_bytes_per_sec(), announced)
                            };
                            let daemon_policy = shared.daemon_clipboard_tracker.as_ref()
                                .map(|tracker| tracker.clipboard_policy());
                            let mut live_clipboard_permissions = permissions_rx.clone();
                            let mut live_shutdown = shutdown_rx.clone();
                            tokio::spawn(async move {
                                let _permit = fetch_permit;
                                let read_res = tokio::select! {
                                    biased;
                                    _ = live_shutdown.changed() => return,
                                    _ = live_clipboard_permissions.changed(), if !live_clipboard_permissions.borrow().can_clipboard() => return,
                                    r = async {
                                        let offer = announced.ok_or_else(|| HostError::Clipboard("clipboard offer expired".into()))?;
                                        cb.read_offered_mime(&offer, &req.mime_type).await
                                    } => r,
                                };
                                match read_res {
                                    Ok(bytes) => {
                                        let req_max = if req.max_bytes > 0 {
                                            (req.max_bytes as usize).min(host_max_bytes)
                                        } else {
                                            host_max_bytes
                                        };
                                        if bytes.len() > req_max {
                                            let cancel = ControlEnvelope {
                                                payload: Some(
                                                    control_envelope::Payload::ClipboardFetchCancel(
                                                        proto::ClipboardFetchCancel {
                                                            offer_id: req.offer_id,
                                                            reason: "payload exceeds max_bytes".into(),
                                                        },
                                                    ),
                                                ),
                                            };
                                            let mut w = tx.lock().await;
                                            let _ = write_tcp_mux_frame(
                                                &mut *w,
                                                &TcpMuxFrame::new(
                                                    ChannelId::Clipboard,
                                                    Bytes::from(cancel.encode_to_vec()),
                                                ),
                                            )
                                            .await;
                                            return;
                                        }
                                        let total_bytes = bytes.len() as u64;
                                        let slicer = ClipboardSyncEngine::with_params(
                                            Duration::from_millis(500),
                                            max_chunk,
                                            max_bps,
                                        );
                                        for (offset, chunk_data, is_last) in
                                            slicer.slice_for_lazy_send(&bytes)
                                        {
                                            let chunk_len = chunk_data.len();
                                            let env = ControlEnvelope {
                                                payload: Some(
                                                    control_envelope::Payload::ClipboardFetchChunk(
                                                        proto::ClipboardFetchChunk {
                                                            offer_id: req.offer_id,
                                                            mime_type: req.mime_type.clone(),
                                                            offset,
                                                            total_bytes,
                                                            data: chunk_data,
                                                            is_last,
                                                        },
                                                    ),
                                                ),
                                            };
                                            {
                                                let mut w = tx.lock().await;
                                                // The writer can be queued behind another stream during revocation.
                                                if *live_shutdown.borrow()
                                                    || !live_clipboard_permissions.borrow().can_clipboard()
                                                    || daemon_policy.as_ref().is_some_and(|rx|
                                                        rx.borrow().is_none() || rx.has_changed().unwrap_or(true))
                                                {
                                                    break;
                                                }
                                                if write_tcp_mux_frame(
                                                    &mut *w,
                                                    &TcpMuxFrame::new(
                                                        ChannelId::Clipboard,
                                                        Bytes::from(env.encode_to_vec()),
                                                    ),
                                                )
                                                .await
                                                .is_err()
                                                {
                                                    break;
                                                }
                                            }
                                            if !is_last && max_bps > 0 && chunk_len > 0 {
                                                let pace = Duration::from_secs_f64(
                                                    chunk_len as f64 / max_bps as f64,
                                                );
                                                tokio::select! {
                                                    biased;
                                                    _ = live_shutdown.changed() => break,
                                                    _ = live_clipboard_permissions.changed() => {
                                                        if !live_clipboard_permissions.borrow().can_clipboard() {
                                                            break;
                                                        }
                                                    }
                                                    _ = tokio::time::sleep(pace) => {}
                                                }
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        let cancel = ControlEnvelope {
                                            payload: Some(
                                                control_envelope::Payload::ClipboardFetchCancel(
                                                    proto::ClipboardFetchCancel {
                                                        offer_id: req.offer_id,
                                                        reason: e.to_string(),
                                                    },
                                                ),
                                            ),
                                        };
                                        let mut w = tx.lock().await;
                                        let _ = write_tcp_mux_frame(
                                            &mut *w,
                                            &TcpMuxFrame::new(
                                                ChannelId::Clipboard,
                                                Bytes::from(cancel.encode_to_vec()),
                                            ),
                                        )
                                        .await;
                                    }
                                }
                            });
                        }
                    }
                    Some(control_envelope::Payload::ClipboardFetchChunk(chunk)) => {
                        let (host_clip_enabled, host_dir) = {
                            let s = shared.admin_state.settings.read().unwrap();
                            (s.clipboard_enabled, s.clipboard_direction.clone())
                        };
                        if !host_clip_enabled
                            || !permissions_rx.borrow().can_clipboard()
                            || !clipboard_sync_enabled.load(Ordering::Acquire)
                            || host_dir == "host_to_client"
                            || clipboard_dir_mode.load(Ordering::Acquire) == 2
                        {
                            continue;
                        }
                        let res = clip_engine.lock().unwrap().ingest_lazy_chunk(
                            chunk.offer_id,
                            &chunk.mime_type,
                            chunk.offset,
                            chunk.total_bytes,
                            &chunk.data,
                            chunk.is_last,
                        );
                        match res {
                            Ok(Some(complete)) => {
                                let mut map = pending_clip_fetches.lock().unwrap();
                                if let Some(waiters) =
                                    map.remove(&(chunk.offer_id, chunk.mime_type.clone()))
                                {
                                    for tx in waiters {
                                        let _ = tx.send(Ok(complete.clone()));
                                    }
                                } else if chunk.mime_type.is_empty() {
                                    let keys: Vec<(u64, String)> = map
                                        .keys()
                                        .filter(|(oid, _)| *oid == chunk.offer_id)
                                        .cloned()
                                        .collect();
                                    for k in keys {
                                        if let Some(waiters) = map.remove(&k) {
                                            for tx in waiters {
                                                let _ = tx.send(Ok(complete.clone()));
                                            }
                                        }
                                    }
                                }
                            }
                            Ok(None) => {}
                            Err(err) => {
                                let mut map = pending_clip_fetches.lock().unwrap();
                                if let Some(waiters) =
                                    map.remove(&(chunk.offer_id, chunk.mime_type.clone()))
                                {
                                    for tx in waiters {
                                        let _ = tx.send(Err(HostError::Clipboard(err.clone())));
                                    }
                                } else {
                                    let keys: Vec<(u64, String)> = map
                                        .keys()
                                        .filter(|(oid, _)| *oid == chunk.offer_id)
                                        .cloned()
                                        .collect();
                                    for k in keys {
                                        if let Some(waiters) = map.remove(&k) {
                                            for tx in waiters {
                                                let _ =
                                                    tx.send(Err(HostError::Clipboard(err.clone())));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    Some(control_envelope::Payload::ClipboardFetchCancel(cancel)) => {
                        clip_engine
                            .lock()
                            .unwrap()
                            .cancel_offer_fetches(cancel.offer_id);
                        let mut map = pending_clip_fetches.lock().unwrap();
                        let keys: Vec<(u64, String)> = map
                            .keys()
                            .filter(|(oid, _)| *oid == cancel.offer_id)
                            .cloned()
                            .collect();
                        for k in keys {
                            if let Some(waiters) = map.remove(&k) {
                                for tx in waiters {
                                    let _ = tx.send(Err(HostError::Clipboard(cancel.reason.clone())));
                                }
                            }
                        }
                    }
                    Some(control_envelope::Payload::VirtualDisplay(vd_cmd)) => {
                        if !permissions_rx.borrow().can_mutate_host_state() {
                            warn!("VirtualDisplay command rejected in view-only session");
                            continue;
                        }
                        match vd_cmd.command {
                            Some(proto::virtual_display_command::Command::Create(create_req)) => {
                                if !shared.virtual_display.is_supported() {
                                    warn!("Virtual display create rejected: backend unsupported");
                                    continue;
                                }
                                if active_virtual_display_ids.len() >= MAX_VIRTUAL_DISPLAYS_PER_SESSION {
                                    warn!("Virtual display limit per session reached");
                                    continue;
                                }
                                let spec = VirtualDisplaySpec {
                                    width: create_req.width.clamp(640, 7680),
                                    height: create_req.height.clamp(360, 4320),
                                    refresh_mhz: create_req.refresh_mhz.clamp(30_000, 240_000),
                                    hdr: create_req.hdr,
                                };
                                let vd_be = shared.virtual_display.clone();
                                match tokio::task::spawn_blocking(move || {
                                    vd_be.create_virtual_display(spec)
                                })
                                .await
                                .unwrap_or_else(|e| {
                                    Err(HostError::Capture(format!(
                                        "virtual display task failed: {e}"
                                    )))
                                }) {
                                    Ok(created) => {
                                        let vd = created.display;
                                        info!(
                                            display_id = vd.display_id,
                                            width = vd.width,
                                            height = vd.height,
                                            refresh_mhz = vd.refresh_mhz,
                                            "Virtual display created; hot-restarting VideoPipeline with immediate IDR"
                                        );
                                        if !active_virtual_display_ids.contains(&vd.display_id) {
                                            active_virtual_display_ids.push(vd.display_id);
                                        }
                                        active_override_factory = created.override_video_factory;
                                        let vd_resp = ControlEnvelope {
                                            payload: Some(
                                                control_envelope::Payload::VirtualDisplayResponse(
                                                    proto::VirtualDisplayResponse {
                                                        created: true,
                                                        display_id: vd.display_id,
                                                        name: vd.name.clone(),
                                                        width: vd.width,
                                                        height: vd.height,
                                                        refresh_mhz: vd.refresh_mhz,
                                                    },
                                                ),
                                            ),
                                        };
                                        {
                                            let mut w = tcp_tx.lock().await;
                                            let _ = write_tcp_mux_frame(
                                                &mut *w,
                                                &TcpMuxFrame::new(
                                                    ChannelId::VirtualDisplay,
                                                    Bytes::from(vd_resp.encode_to_vec()),
                                                ),
                                            )
                                            .await;
                                        }

                                        // Hot-restart shared primary VideoPipeline at the new virtual display dimensions
                                        let profile = active_profile_state.read().unwrap().clone();
                                        let mut vcfg = active_video_cfg.clone().unwrap_or_else(|| {
                                            video_cfg_from_proto(None, &profile)
                                        });
                                        vcfg.display_id = vd.display_id;
                                        vcfg.width = vd.width;
                                        vcfg.height = vd.height;
                                        vcfg.fps = (vd.refresh_mhz / 1000).clamp(30, 240);
                                        if create_req.hdr {
                                            vcfg.color_space = ColorSpace::Bt2020Hdr10;
                                        }
                                        active_video_cfg = Some(vcfg.clone());
                                        let factory = active_override_factory
                                            .clone()
                                            .unwrap_or_else(|| shared.video_factory.clone());
                                        let hub = shared.media_hub.clone();
                                        let webrtc = shared.webrtc.clone();
                                        if let Ok(Err(e)) = tokio::task::spawn_blocking(move || {
                                            hub.reconfigure_video(0, vcfg, Some(factory), webrtc)
                                        })
                                        .await
                                        {
                                            warn!(error = %e, "failed to hot-restart VideoPipeline onto virtual display");
                                        }
                                    }
                                    Err(e) => {
                                        warn!(error = %e, "create_virtual_display failed");
                                    }
                                }
                            }
                            Some(proto::virtual_display_command::Command::Destroy(destroy_req)) => {
                                let did = destroy_req.display_id;
                                if !active_virtual_display_ids.contains(&did) {
                                    warn!(
                                        display_id = did,
                                        "VirtualDisplay::Destroy rejected: display_id was not created by this session"
                                    );
                                    continue;
                                }
                                let vd_be = shared.virtual_display.clone();
                                let _ = tokio::task::spawn_blocking(move || {
                                    vd_be.destroy_virtual_display(did)
                                })
                                .await;
                                active_virtual_display_ids.retain(|&id| id != did);
                                active_override_factory = None;
                                let vd_resp = ControlEnvelope {
                                    payload: Some(
                                        control_envelope::Payload::VirtualDisplayResponse(
                                            proto::VirtualDisplayResponse {
                                                created: false,
                                                display_id: did,
                                                name: String::new(),
                                                width: 0,
                                                height: 0,
                                                refresh_mhz: 0,
                                            },
                                        ),
                                    ),
                                };
                                {
                                    let mut w = tcp_tx.lock().await;
                                    let _ = write_tcp_mux_frame(
                                        &mut *w,
                                        &TcpMuxFrame::new(
                                            ChannelId::VirtualDisplay,
                                            Bytes::from(vd_resp.encode_to_vec()),
                                        ),
                                    )
                                    .await;
                                }

                                // Hot-restart shared primary VideoPipeline back onto physical display 0
                                if let Some(mut vcfg) = active_video_cfg.clone() {
                                    vcfg.display_id = 0;
                                    if let Ok(displays) = shared.video_factory.probe_displays()
                                        && let Some(primary) = displays.first()
                                    {
                                        vcfg.width = primary.width;
                                        vcfg.height = primary.height;
                                    }
                                    active_video_cfg = Some(vcfg.clone());
                                    let hub = shared.media_hub.clone();
                                    let factory = shared.video_factory.clone();
                                    let webrtc = shared.webrtc.clone();
                                    let _ = tokio::task::spawn_blocking(move || {
                                        hub.reconfigure_video(0, vcfg, Some(factory), webrtc)
                                    })
                                    .await;
                                }
                            }
                            None => {}
                        }
                    }
                    Some(control_envelope::Payload::PathMigrationOffer(offer)) => {
                        let req_kind = proto::LinkProfileKind::try_from(offer.target_profile)
                            .unwrap_or(proto::LinkProfileKind::LanDirect);
                        let reg_opt =
                            (!offer.relay_region.is_empty()).then_some(offer.relay_region.clone());
                        let mut new_prof = match req_kind {
                            proto::LinkProfileKind::LanDirect => LinkProfile::lan_direct(),
                            proto::LinkProfileKind::TailscaleP2p => LinkProfile::tailscale_p2p(),
                            proto::LinkProfileKind::RelayP2p => LinkProfile::relay_p2p(),
                            proto::LinkProfileKind::TailscaleDerp => {
                                LinkProfile::tailscale_derp(reg_opt)
                            }
                            proto::LinkProfileKind::RelayTunnel => {
                                LinkProfile::relay_tunnel(reg_opt)
                            }
                            proto::LinkProfileKind::Unspecified => LinkProfile::tailscale_p2p(),
                        };
                        if offer.probed_mtu_payload >= 1000 {
                            let clamped = (offer.probed_mtu_payload as usize)
                                .min(new_prof.max_udp_payload_bytes);
                            new_prof.set_max_udp_payload_bytes(clamped);
                        }
                        // Enforce AGENTS.md §2.2 redline: while the active UDP egress still routes
                        // through a relay ticket, never allow PathMigrationOffer to escalate above
                        // the RelayTunnel ceiling (1150B / 15 Mbps).
                        if peer_udp_addr
                            .read()
                            .unwrap()
                            .is_some_and(|p| p.relay_ticket.is_some())
                            && !matches!(
                                new_prof.kind,
                                LinkProfileKind::RelayTunnel | LinkProfileKind::TailscaleDerp
                            )
                        {
                            new_prof = LinkProfile::relay_tunnel(new_prof.derp_region.clone());
                        }
                        // Enforce Host admin transport policy overrides on mid-session migration too
                        // so a client can NEVER escalate bitrate/MTU/FEC/profile past admin bounds.
                        {
                            let hset = shared.admin_state.settings.read().unwrap();
                            apply_host_link_policy(&mut new_prof, &hset);
                        }
                        let new_label = match new_prof.kind {
                            LinkProfileKind::LanDirect => "LanDirect",
                            LinkProfileKind::TailscaleP2p => "TailscaleP2p",
                            LinkProfileKind::RelayP2p => "RelayP2p",
                            LinkProfileKind::TailscaleDerp => "TailscaleDerp",
                            LinkProfileKind::RelayTunnel => "RelayTunnel",
                        };
                        *active_profile_state.write().unwrap() = new_prof.clone();
                        tx_cipher.lock().unwrap().update_link_profile(&new_prof);
                        abr_state.lock().unwrap().set_link_profile(new_prof.clone());
                        if let Some(entry) = shared
                            .admin_state
                            .active_sessions
                            .write()
                            .unwrap()
                            .get_mut(&session_id)
                        {
                            entry.info.link_profile = new_label.to_owned();
                        }
                        info!(
                            session_id = format_args!("0x{:016x}", session_id),
                            new_profile = new_label,
                            mtu = new_prof.max_udp_payload_bytes,
                            "Accepted mid-session PathMigrationOffer and updated LinkProfile live"
                        );
                        let ack_env = ControlEnvelope {
                            payload: Some(control_envelope::Payload::PathMigrationAck(
                                proto::PathMigrationAck {
                                    migration_id: offer.migration_id,
                                    accepted: true,
                                    active_profile: proto_from_link_kind(new_prof.kind) as i32,
                                    max_udp_payload_bytes: new_prof.max_udp_payload_bytes as u32,
                                    reason: format!("migrated to {new_label}"),
                                },
                            )),
                        };
                        let upd_env = link_profile_update(&new_prof);
                        let mut w = tcp_tx.lock().await;
                        let _ = write_tcp_mux_frame(
                            &mut *w,
                            &TcpMuxFrame::new(
                                ChannelId::ControlSignaling,
                                Bytes::from(ack_env.encode_to_vec()),
                            ),
                        )
                        .await;
                        let _ = write_tcp_mux_frame(
                            &mut *w,
                            &TcpMuxFrame::new(
                                ChannelId::ControlSignaling,
                                Bytes::from(upd_env.encode_to_vec()),
                            ),
                        )
                        .await;
                    }
                    Some(control_envelope::Payload::ChatMessage(chat)) => {
                        let _ = shared.admin_state.submit_peer_room_chat(
                            session_id,
                            client_display_name.clone(),
                            &chat.text,
                        );
                    }
                    Some(control_envelope::Payload::AnnotationEvent(mut ann)) => {
                        let perms = *permissions_rx.borrow();
                        if !perms.view_only {
                            ann.points.truncate(512);
                            ann.from_host = false;
                            let action_str = match proto::AnnotationAction::try_from(ann.action) {
                                Ok(proto::AnnotationAction::Stroke) => "stroke",
                                Ok(proto::AnnotationAction::Laser) => "laser",
                                Ok(proto::AnnotationAction::Undo) => "undo",
                                Ok(proto::AnnotationAction::Clear) => "clear",
                                _ => "stroke",
                            };
                            let pts: Vec<[f32; 2]> = ann
                                .points
                                .iter()
                                .map(|p| [p.x.clamp(0.0, 1.0), p.y.clamp(0.0, 1.0)])
                                .collect();
                            let ws_json = serde_json::json!({
                                "type": "annotation",
                                "stroke_id": ann.stroke_id,
                                "action": action_str,
                                "display_id": ann.display_id,
                                "color_argb": ann.color_argb,
                                "stroke_width": ann.stroke_width.clamp(0.5, 40.0),
                                "points": pts,
                                "from_host": false,
                            })
                            .to_string();
                            shared.webrtc.broadcast_annotation_json(&ws_json);
                        }
                    }
                    Some(control_envelope::Payload::ControlHandoffRequest(req)) => {
                        let allow_handoff = shared
                            .admin_state
                            .settings
                            .read()
                            .unwrap()
                            .allow_control_handoff;
                        let _ = shared.admin_state.control_arbiter.request_handoff(
                            session_id,
                            req.reason,
                            allow_handoff,
                        );
                    }
                    Some(control_envelope::Payload::ControlHandoffDecision(dec)) => {
                        let allow_handoff = shared
                            .admin_state
                            .settings
                            .read()
                            .unwrap()
                            .allow_control_handoff;
                        let _ = shared.admin_state.control_arbiter.respond_handoff(
                            session_id,
                            dec.request_id,
                            dec.approve,
                            dec.reason,
                            allow_handoff,
                        );
                    }
                    Some(control_envelope::Payload::ControlRelease(_)) => {
                        let allow_handoff = shared
                            .admin_state
                            .settings
                            .read()
                            .unwrap()
                            .allow_control_handoff;
                        let _ = shared
                            .admin_state
                            .control_arbiter
                            .release_control(session_id, allow_handoff);
                    }
                    Some(control_envelope::Payload::Ping(ping)) => {
                        let pong = ControlEnvelope {
                            payload: Some(control_envelope::Payload::Pong(proto::KeepalivePong {
                                nonce: ping.nonce,
                                echoed_sent_at_us: ping.sent_at_us,
                                responder_at_us: 0,
                            })),
                        };
                        let mut w = tcp_tx.lock().await;
                        let _ = write_tcp_mux_frame(
                            &mut *w,
                            &TcpMuxFrame::new(
                                ChannelId::ControlSignaling,
                                Bytes::from(pong.encode_to_vec()),
                            ),
                        )
                        .await;
                    }
                    _ => {}
                }
            }
        }
    }

    if let Some((reason, detail)) = termination_notice {
        let term_env = ControlEnvelope {
            payload: Some(control_envelope::Payload::SessionTerminated(
                proto::SessionTerminated {
                    reason: reason as i32,
                    detail,
                    allow_reconnect: false,
                },
            )),
        };
        let tcp_frame = TcpMuxFrame::new(
            ChannelId::ControlSignaling,
            Bytes::from(term_env.encode_to_vec()),
        );
        let _ = tokio::time::timeout(Duration::from_millis(200), async {
            let mut w = tcp_tx.lock().await;
            let _ = write_tcp_mux_frame(&mut *w, &tcp_frame).await;
            let _ = w.flush().await;
        })
        .await;

        // Also transmit a 3x encrypted UDP keepalive termination burst `[0x03, reason_u8]` so
        // clients receive an immediate non-retryable disconnect even if TCP FIN is lost during OS shutdown.
        let peer_snap = *peer_udp_addr.read().unwrap();
        if let Some(peer) = peer_snap {
            let udp_payload = [0x03u8, reason as u8];
            let sock = shared.udp_sock.read().unwrap().clone();
            let mut relay_buf = Vec::with_capacity(64);
            for i in 0..3u8 {
                let sealed = {
                    let mut c = tx_cipher.lock().unwrap();
                    c.seal_packet(UdpPacketType::EncryptedKeepalive, 0, &udp_payload)
                };
                if let Ok((_, wire_term)) = sealed {
                    if let Some(ticket) = peer.relay_ticket {
                        wrap_relay_udp_packet_into(ticket, true, &wire_term, &mut relay_buf);
                        let _ = sock.send_to(&relay_buf, peer.addr).await;
                    } else {
                        let _ = sock.send_to(&wire_term, peer.addr).await;
                    }
                }
                if i < 2 {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            }
        }
    }

    stop_all_media_streams_async(
        session_id,
        &shared.media_hub,
        &shared.webrtc,
        &mut active_media_streams,
    )
    .await;
    session_abort_flag.store(true, Ordering::Release);
    push_receipts.lock().unwrap().clear();
    pending_host_file_offers.lock().unwrap().clear();
    // Capture live admin-adjusted base permissions BEFORE unregistering so 30s session resume
    // can NEVER bypass mid-session permission restrictions (H-1).
    let live_resume_permissions = shared
        .admin_state
        .control_arbiter
        .base_permissions_of(session_id)
        .unwrap_or(initial_session_permissions);
    // Unregister from authoritative ControlArbiter first: releases all held keys/mouse buttons
    // ONLY if this session was the active controller (never disturbing another controller when
    // an observer disconnects!).
    let (auto_promote, allow_handoff) = {
        let s = shared.admin_state.settings.read().unwrap();
        (
            s.auto_promote_observer_on_disconnect,
            s.allow_control_handoff,
        )
    };
    let _was_controller =
        shared
            .admin_state
            .control_arbiter
            .unregister(session_id, auto_promote, allow_handoff);
    let is_last_session = shared.admin_state.control_arbiter.participant_count() == 0;

    // Retain a 30s resumable session token ONLY for unexpected drops (never clean StopStream/kick/shutdown),
    // recording live base permissions + original auth trust source (C-1, H-1).
    if !clean_stop_requested
        && !*kick_rx.borrow()
        && !*shutdown_rx.borrow()
        && (disconnect_reason == "client_disconnected" || replaced_by_resume)
        && let Some(via) = auth_trust_source
    {
        let mut reg = shared.admin_state.resumable_sessions.lock().unwrap();
        let now = Instant::now();
        reg.retain(|_, e| e.expires_at > now);
        if reg.len() < 128 {
            reg.insert(
                session_id,
                crate::pairing::ResumableSessionEntry {
                    client_node_id,
                    resume_token: session_resume_token,
                    permissions: live_resume_permissions,
                    via,
                    was_explicitly_approved: session_was_explicitly_approved,
                    expires_at: now + Duration::from_secs(30),
                },
            );
        }
    }
    stop_active_audio_async(session_id, &shared.media_hub, &mut active_audio).await;
    {
        let mixer = shared.admin_state.vmic_mixer.clone();
        let _ = tokio::task::spawn_blocking(move || mixer.remove_session(session_id)).await;
    }
    if shared
        .admin_state
        .vcam_owner_session_id
        .compare_exchange(session_id, 0, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        let vcam = shared.virtual_camera.clone();
        let _ = tokio::task::spawn_blocking(move || vcam.stop()).await;
    }
    if privacy_engaged {
        let priv_be = shared.privacy.clone();
        let _ = tokio::task::spawn_blocking(move || priv_be.restore()).await;
    }
    if let Some(guard) = speaker_mute_guard.take() {
        let _ = tokio::task::spawn_blocking(move || guard.restore()).await;
    }
    if !replaced_by_resume
        && quit_app_on_disconnect
        && let Some(pgid) = launched_app_pgid.take()
    {
        terminate_launched_app_group(pgid);
        shared.admin_state.audit_log.record(
            "app_terminated",
            &client_display_name,
            client_node_id.to_string(),
            peer_addr.to_string(),
            link_label,
            format!("quit_app_on_disconnect terminated pgid={pgid}"),
        );
    }
    if !replaced_by_resume
        && is_last_session
        && let Some((hook_ctx, app_undo, app_cwd, global_undo)) = active_hook_ctx.take()
    {
        if let Some(ref u) = app_undo {
            let res = run_lifecycle_hook("app_undo", u, app_cwd.as_deref(), &hook_ctx).await;
            shared.admin_state.audit_log.record(
                "hook_executed",
                &client_display_name,
                client_node_id.to_string(),
                peer_addr.to_string(),
                link_label,
                res.detail,
            );
        }
        if let Some(ref gu) = global_undo {
            let res = run_lifecycle_hook("global_undo", gu, None, &hook_ctx).await;
            shared.admin_state.audit_log.record(
                "hook_executed",
                &client_display_name,
                client_node_id.to_string(),
                peer_addr.to_string(),
                link_label,
                res.detail,
            );
        }
    }
    if !replaced_by_resume
        && is_last_session
        && shared
            .admin_state
            .settings
            .read()
            .unwrap()
            .lock_on_disconnect
        && let Ok(Err(e)) = tokio::task::spawn_blocking(lock_host_session).await
    {
        warn!(error = %e, "lock_on_disconnect failed");
    }
    shared.admin_state.audit_log.record(
        "disconnected",
        &client_display_name,
        client_node_id.to_string(),
        peer_addr.to_string(),
        link_label,
        disconnect_reason.clone(),
    );
    if !replaced_by_resume {
        shared.admin_state.emit_event_notification(
            crate::HostEventNotification::ClientDisconnected {
                client_name: client_display_name.clone(),
                reason: disconnect_reason,
            },
        );
    }
    if !replaced_by_resume && !active_virtual_display_ids.is_empty() {
        let vd_be = shared.virtual_display.clone();
        let _ = tokio::task::spawn_blocking(move || {
            for vd_id in active_virtual_display_ids {
                let _ = vd_be.destroy_virtual_display(vd_id);
            }
        })
        .await;
    }
    shared
        .admin_state
        .active_sessions
        .write()
        .unwrap()
        .remove(&session_id);
    shared.admin_state.on_session_left();
    shared.sessions.write().unwrap().remove(&session_id);
    input_task.abort();
    voice_up_task.abort();
    cam_up_task.abort();
    haptics_task.abort();
    if let Some(t) = clipboard_watch_task {
        t.abort();
    }
    Ok(())
}

type PendingClipFetches =
    Arc<Mutex<HashMap<(u64, String), Vec<tokio::sync::oneshot::Sender<Result<Bytes, HostError>>>>>>;

struct SessionClipboardLazyFetcher<W> {
    tcp_tx: Arc<AsyncMutex<W>>,
    policy: Option<tokio::sync::watch::Receiver<Option<u64>>>,
    pending: PendingClipFetches,
    clip_engine: Arc<Mutex<ClipboardSyncEngine>>,
}

#[async_trait]
impl<W: tokio::io::AsyncWrite + Unpin + Send> ClipboardLazyFetcher
    for SessionClipboardLazyFetcher<W>
{
    async fn fetch_mime(&self, offer_id: u64, mime_type: &str) -> Result<Bytes, HostError> {
        let mut policy = self.policy.clone();
        if policy
            .as_mut()
            .is_some_and(|rx| rx.borrow_and_update().is_none())
        {
            return Err(HostError::Clipboard("clipboard sync is disabled".into()));
        }
        let key = (offer_id, mime_type.to_owned());
        let (tx, rx) = tokio::sync::oneshot::channel();
        // Coalesce concurrent Wayland/Klipper paste requests for the exact `(offer_id, mime_type)`
        // pair so we send one wire request per MIME and deliver matching bytes to every waiter
        // without cross-MIME payload corruption.
        let need_wire_req = {
            let mut map = self.pending.lock().unwrap();
            let waiters = map.entry(key.clone()).or_default();
            let first = waiters.is_empty();
            waiters.push(tx);
            first
        };

        if need_wire_req {
            self.clip_engine
                .lock()
                .unwrap()
                .register_fetch_request(offer_id, mime_type);
            let env = ControlEnvelope {
                payload: Some(control_envelope::Payload::ClipboardFetchRequest(
                    proto::ClipboardFetchRequest {
                        offer_id,
                        mime_type: mime_type.to_owned(),
                        max_bytes: 32 * 1024 * 1024,
                    },
                )),
            };
            let send_res = {
                let mut w = self.tcp_tx.lock().await;
                // Never cancel write_all mid-frame on a shared connection.
                if policy
                    .as_ref()
                    .is_some_and(|rx| rx.has_changed().unwrap_or(true))
                {
                    Err("clipboard policy changed".to_owned())
                } else {
                    write_tcp_mux_frame(
                        &mut *w,
                        &TcpMuxFrame::new(ChannelId::Clipboard, Bytes::from(env.encode_to_vec())),
                    )
                    .await
                    .map_err(|e| e.to_string())
                }
            };
            if let Err(msg) = send_res {
                self.clip_engine
                    .lock()
                    .unwrap()
                    .cancel_fetch_request(offer_id, mime_type);
                if let Some(waiters) = self.pending.lock().unwrap().remove(&key) {
                    for wtx in waiters {
                        let _ = wtx.send(Err(HostError::Clipboard(msg.clone())));
                    }
                }
                return Err(HostError::Clipboard(msg));
            }
        }

        let result = tokio::select! {
            biased;
            _ = async {
                match &mut policy {
                    Some(policy) => { let _ = policy.changed().await; }
                    None => std::future::pending::<()>().await,
                }
            } => Err(HostError::Clipboard("clipboard policy changed".into())),
            response = tokio::time::timeout(Duration::from_secs(10), rx) => match response {
                Ok(Ok(res)) => res,
                Ok(Err(_)) => Err(HostError::Clipboard("clipboard fetch channel closed".into())),
                Err(_) => Err(HostError::Clipboard("lazy clipboard fetch timed out (10s)".into())),
            }
        };
        if result.is_err() {
            let mut map = self.pending.lock().unwrap();
            if let Some(waiters) = map.get_mut(&key) {
                waiters.retain(|w| !w.is_closed());
                if waiters.is_empty() {
                    map.remove(&key);
                    self.clip_engine
                        .lock()
                        .unwrap()
                        .cancel_fetch_request(offer_id, mime_type);
                }
            }
        }
        result
    }
}

fn clipboard_offer_to_proto(offer: &ClipboardOfferMeta) -> proto::ClipboardOffer {
    proto::ClipboardOffer {
        offer_id: offer.offer_id,
        sha256_hash: Bytes::copy_from_slice(&offer.sha256_hash),
        formats: offer
            .formats
            .iter()
            .map(|f| proto::ClipboardMimeMeta {
                mime_type: f.mime_type.clone(),
                byte_len: f.byte_len,
            })
            .collect(),
    }
}

fn clipboard_offer_from_proto(offer: proto::ClipboardOffer) -> Option<ClipboardOfferMeta> {
    if offer.sha256_hash.len() != 32 {
        return None;
    }
    let mut sha = [0u8; 32];
    sha.copy_from_slice(&offer.sha256_hash);
    Some(ClipboardOfferMeta {
        offer_id: offer.offer_id,
        sha256_hash: sha,
        formats: offer
            .formats
            .into_iter()
            .map(|f| ClipboardFormatMeta {
                mime_type: f.mime_type,
                byte_len: f.byte_len,
            })
            .collect(),
    })
}

struct VideoPacerHandle {
    stop_flag: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl VideoPacerHandle {
    fn stop(mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

async fn stop_media_stream_async(
    session_id: u64,
    media_hub: &Arc<SharedMediaHub>,
    webrtc: &Arc<dyn WebRtcGatewayHook>,
    streams: &mut HashMap<u8, VideoPacerHandle>,
    stream_id: u8,
) {
    let pacer_opt = streams.remove(&stream_id);
    let hub = media_hub.clone();
    let webrtc_c = webrtc.clone();
    let _ = tokio::task::spawn_blocking(move || {
        hub.unsubscribe_video(session_id, stream_id, &webrtc_c);
        if let Some(pacer) = pacer_opt {
            pacer.stop();
        }
    })
    .await;
}

async fn stop_all_media_streams_async(
    session_id: u64,
    media_hub: &Arc<SharedMediaHub>,
    webrtc: &Arc<dyn WebRtcGatewayHook>,
    streams: &mut HashMap<u8, VideoPacerHandle>,
) {
    let drained: Vec<VideoPacerHandle> = streams.drain().map(|(_, v)| v).collect();
    let hub = media_hub.clone();
    let webrtc_c = webrtc.clone();
    let _ = tokio::task::spawn_blocking(move || {
        hub.unsubscribe_all_video(session_id, &webrtc_c);
        for pacer in drained {
            pacer.stop();
        }
    })
    .await;
}

async fn stop_active_audio_async(
    session_id: u64,
    media_hub: &Arc<SharedMediaHub>,
    active: &mut Option<tokio::task::JoinHandle<()>>,
) {
    if let Some(task) = active.take() {
        task.abort();
    }
    let hub = media_hub.clone();
    let _ = tokio::task::spawn_blocking(move || {
        hub.unsubscribe_audio(session_id);
    })
    .await;
}

/// Per-session encrypted UDP sender consuming O(1) `Bytes`-refcounted `EncodedAudioPacket`s from `SharedMediaHub`.
fn spawn_audio_sender_task(
    mut opus_rx: mpsc::Receiver<EncodedAudioPacket>,
    udp_sock_slot: Arc<RwLock<Arc<UdpSocket>>>,
    peer_udp_addr: Arc<RwLock<Option<PeerUdpDest>>>,
    cipher: Arc<Mutex<UdpTxCipher>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(pkt) = opus_rx.recv().await {
            let Some(peer) = *peer_udp_addr.read().unwrap() else {
                continue;
            };
            let inner = encode_audio_datagram(ChannelId::AudioDown, &pkt);
            let sealed = {
                let mut c = cipher.lock().unwrap();
                c.seal_packet(UdpPacketType::EncryptedData, 0, &inner)
            };
            if let Ok((_, wire)) = sealed {
                let sock = udp_sock_slot.read().unwrap().clone();
                if let Some(tid) = peer.relay_ticket {
                    let wrapped = wrap_relay_udp_packet(tid, true, &wire);
                    let _ = sock.send_to(&wrapped, peer.addr).await;
                } else {
                    let _ = sock.send_to(&wire, peer.addr).await;
                }
            }
        }
    })
}

/// Encoder-local counters restart at a display switch. Keep wire IDs increasing
/// across those resets while retaining forward gaps so the client can request
/// an IDR after a dropped reference frame. Each pacer starts with a fresh source.
fn next_wire_frame(last: &AtomicU32, source: &mut Option<u32>, current: u32) -> u32 {
    let step = source
        .replace(current)
        .map_or(1, |prev| current.saturating_sub(prev).max(1));
    last.fetch_add(step, Ordering::Relaxed).wrapping_add(step)
}

/// Dedicated OS sub-millisecond token-bucket FEC-then-Encrypt video pacer.
///
/// Directly consumes the 2-slot `crossbeam::Receiver<EncodedPacket>` (eliminating the second
/// Tokio queue and Tokio's 1 ms `sleep(120µs)` timer stall that previously added 22-92 ms on IDRs),
/// reuses a persistent `StatefulFecEncoder` + pre-allocated wire slab, and transmits in batched
/// `sendmmsg` bursts smoothly spread across <= 2.5 ms for large keyframes & P-frames.
#[allow(clippy::too_many_arguments)]
fn spawn_udp_video_pacer(
    pkt_rx: LatestFrameQueue,
    wire_frame: Arc<AtomicU32>,
    udp_sock_slot: Arc<RwLock<Arc<UdpSocket>>>,
    peer_udp_addr: Arc<RwLock<Option<PeerUdpDest>>>,
    cipher: Arc<Mutex<UdpTxCipher>>,
    profile_state: Arc<RwLock<LinkProfile>>,
    abr_state: Arc<Mutex<AbrController>>,
    tcp_tx: Arc<AsyncMutex<tokio::io::WriteHalf<tokio_rustls::server::TlsStream<TcpStream>>>>,
) -> VideoPacerHandle {
    let stop_flag = Arc::new(AtomicBool::new(false));
    let stop_clone = stop_flag.clone();
    let rt_handle = tokio::runtime::Handle::current();

    let join = std::thread::Builder::new()
        .name("prismlink-udp-pacer".into())
        .spawn(move || {
            let mut active_udp_sock = udp_sock_slot.read().unwrap().clone();
            let mut std_udp_opt = clone_std_udp_socket(&active_udp_sock).ok();
            let mut fec_encoder = StatefulFecEncoder::new();
            let mut source_frame = None;
            // Reusable wire packet ring for zero-alloc encryption + `sendmmsg` batching (up to 8/burst).
            const BURST_CAP: usize = 8;
            let mut burst_bufs: Vec<Vec<u8>> =
                (0..BURST_CAP).map(|_| Vec::with_capacity(1500)).collect();
            let mut burst_len: usize;
            let mut relay_scratch = Vec::with_capacity(1536);

            let mut enc_count: u64 = 0;
            let mut cap_sum_us: u64 = 0;
            let mut conv_sum_us: u64 = 0;
            let mut enc_sum_us: u64 = 0;
            let mut enc_max_us: u32 = 0;
            let mut win_start = Instant::now();
            let mut tel_last_sent = Instant::now();
            let mut tel_frames: u32 = 0;
            let mut tel_cap_us: u64 = 0;
            let mut tel_conv_us: u64 = 0;
            let mut tel_enc_us: u64 = 0;
            let mut tel_bytes: u64 = 0;
            // Buffer the latest initial IDR while `peer_udp_addr` is still `None` (during TCP/UDP
            // startup race or 1-RTT PathChallenge) so the instant UDP binds we transmit it immediately.
            let mut pending_initial_idr: Option<prismlink_media_common::EncodedPacket> = None;

            while !stop_clone.load(Ordering::Acquire) {
                let pkt = match pkt_rx.recv_timeout(Duration::from_millis(20)) {
                    Ok(p) => p,
                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                        if peer_udp_addr.read().unwrap().is_some()
                            && let Some(idr_pkt) = pending_initial_idr.take()
                        {
                            idr_pkt
                        } else {
                            continue;
                        }
                    }
                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                };
                enc_count += 1;
                cap_sum_us += u64::from(pkt.capture_duration_us);
                conv_sum_us += u64::from(pkt.convert_duration_us);
                enc_sum_us += u64::from(pkt.encode_duration_us);
                enc_max_us = enc_max_us.max(pkt.encode_duration_us);

                tel_frames += 1;
                tel_cap_us += u64::from(pkt.capture_duration_us);
                tel_conv_us += u64::from(pkt.convert_duration_us);
                tel_enc_us += u64::from(pkt.encode_duration_us);
                tel_bytes += pkt.payload.len() as u64;

                if enc_count.is_multiple_of(120) {
                    let win_secs = win_start.elapsed().as_secs_f64().max(0.001);
                    let host_fps = 120.0 / win_secs;
                    let avg_cap_ms = (cap_sum_us as f64 / 120.0) / 1000.0;
                    let avg_conv_ms = (conv_sum_us as f64 / 120.0) / 1000.0;
                    let avg_enc_ms = (enc_sum_us as f64 / 120.0) / 1000.0;
                    info!(
                        frames = enc_count,
                        host_fps = format_args!("{host_fps:.1}"),
                        is_sw = pkt.is_software_encoder,
                        avg_capture_ms = format_args!("{avg_cap_ms:.2}"),
                        avg_convert_ms = format_args!("{avg_conv_ms:.2}"),
                        avg_encode_ms = format_args!("{avg_enc_ms:.2}"),
                        max_encode_ms = format_args!("{:.2}", enc_max_us as f64 / 1000.0),
                        last_payload_bytes = pkt.payload.len(),
                        "Host video encode window stats"
                    );
                    cap_sum_us = 0;
                    conv_sum_us = 0;
                    enc_sum_us = 0;
                    enc_max_us = 0;
                    win_start = Instant::now();
                }

                // Emit real Host capture/convert/encode telemetry to client every ~250ms (primary stream only)
                let tel_elapsed = tel_last_sent.elapsed();
                if pkt.stream_id == 0 && tel_elapsed >= Duration::from_millis(250) && tel_frames > 0
                {
                    let avg_cap_us = (tel_cap_us / u64::from(tel_frames)) as u32;
                    let avg_conv_us = (tel_conv_us / u64::from(tel_frames)) as u32;
                    let avg_enc_us = (tel_enc_us / u64::from(tel_frames)) as u32;
                    let secs = tel_elapsed.as_secs_f64().max(0.001);
                    let fps_x10 = ((f64::from(tel_frames) / secs) * 10.0).round() as u32;
                    let kbps = ((tel_bytes as f64 * 8.0) / (secs * 1000.0)).round() as u32;
                    let is_sw = pkt.is_software_encoder;
                    let snap = proto::TelemetrySnapshot {
                        timestamp_us: pkt.capture_ts_us,
                        rtt_us: 0,
                        jitter_us: 0,
                        packet_loss_permille: 0,
                        fec_recovered_packets: 0,
                        capture_us: avg_cap_us,
                        encode_us: avg_enc_us,
                        decode_us: 0,
                        render_fps_x10: fps_x10,
                        bitrate_kbps: kbps,
                        convert_us: avg_conv_us,
                        is_software_encoder: is_sw,
                        encoder_label: if is_sw {
                            format!("SW {:?}", pkt.codec)
                        } else {
                            format!("HW {:?}", pkt.codec)
                        },
                        unrecovered_frames: 0,
                    };
                    let env = ControlEnvelope {
                        payload: Some(control_envelope::Payload::Telemetry(snap)),
                    };
                    let tx_clone = tcp_tx.clone();
                    rt_handle.spawn(async move {
                        if let Ok(mut w) = tx_clone.try_lock() {
                            let _ = write_tcp_mux_frame(
                                &mut *w,
                                &TcpMuxFrame::new(
                                    ChannelId::ControlSignaling,
                                    Bytes::from(env.encode_to_vec()),
                                ),
                            )
                            .await;
                        }
                    });
                    tel_last_sent = Instant::now();
                    tel_frames = 0;
                    tel_cap_us = 0;
                    tel_conv_us = 0;
                    tel_enc_us = 0;
                    tel_bytes = 0;
                }

                let Some(peer) = *peer_udp_addr.read().unwrap() else {
                    if pkt.is_idr {
                        pending_initial_idr = Some(pkt);
                    }
                    continue;
                };
                pending_initial_idr = None;
                // Pick up any live UDP socket rebind transparently (R2-M6).
                {
                    let latest_sock = udp_sock_slot.read().unwrap().clone();
                    if !Arc::ptr_eq(&latest_sock, &active_udp_sock) {
                        std_udp_opt = clone_std_udp_socket(&latest_sock).ok();
                        active_udp_sock = latest_sock;
                    }
                }

                let profile = profile_state.read().unwrap().clone();
                let fec_permille = abr_state.lock().unwrap().current_fec_permille();

                // Estimate total shard count so large frames (> 16 shards, IDR or large P-frame)
                // pace smoothly across <= 5 ms total (halving peak IDR burst bandwidth to prevent
                // macOS/Wi-Fi socket ring overflows while staying well inside an 8.33ms 120Hz slot).
                let est_shards = pkt.payload.len().div_ceil(profile.video_shard_bytes.max(1))
                    * (1000 + usize::from(fec_permille))
                    / 1000;
                let total_pace_window_us: u64 = if est_shards > 16 {
                    (est_shards as u64 * 15).min(5_000)
                } else {
                    0
                };
                let frame_start = Instant::now();
                let mut shards_sent: u64 = 0;
                burst_len = 0;

                let mut flush_burst = |bufs: &[Vec<u8>], count: usize| {
                    if count == 0 {
                        return;
                    }
                    if let Some(ticket) = peer.relay_ticket {
                        for buf in &bufs[..count] {
                            wrap_relay_udp_packet_into(ticket, true, buf, &mut relay_scratch);
                            if let Some(ref std_sock) = std_udp_opt {
                                let mut retries = 0u8;
                                loop {
                                    match std_sock.send_to(&relay_scratch, peer.addr) {
                                        Ok(_) => break,
                                        Err(e)
                                            if e.kind() == std::io::ErrorKind::WouldBlock
                                                && retries < 20 =>
                                        {
                                            retries += 1;
                                            if retries <= 4 {
                                                std::thread::yield_now();
                                            } else {
                                                std::thread::sleep(Duration::from_micros(50));
                                            }
                                        }
                                        Err(_) => break,
                                    }
                                }
                            } else {
                                let _ = active_udp_sock.try_send_to(&relay_scratch, peer.addr);
                            }
                        }
                        return;
                    }
                    if let Some(ref std_sock) = std_udp_opt {
                        let mut slices: [&[u8]; BURST_CAP] = [&[]; BURST_CAP];
                        for i in 0..count {
                            slices[i] = bufs[i].as_slice();
                        }
                        let mut sent = 0usize;
                        let mut retries = 0u8;
                        while sent < count && retries < 20 {
                            match send_udp_batch_std(std_sock, peer.addr, &slices[sent..count]) {
                                Ok(n) if n > 0 => {
                                    sent += n;
                                    retries = 0;
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                    retries += 1;
                                    if retries <= 4 {
                                        std::thread::yield_now();
                                    } else {
                                        std::thread::sleep(Duration::from_micros(50));
                                    }
                                }
                                _ => break,
                            }
                        }
                    } else {
                        for buf in &bufs[..count] {
                            let _ = active_udp_sock.try_send_to(buf, peer.addr);
                        }
                    }
                };

                let frame_id = next_wire_frame(&wire_frame, &mut source_frame, pkt.frame_id);
                // Batch-lock the AEAD cipher once per UDP burst (up to `BURST_CAP` shards) rather
                // than locking per shard, dropping the lock before socket flush & pacing sleeps.
                let mut cipher_guard = None;
                let encode_res = fec_encoder.encode_frame_with_sink(
                    frame_id,
                    pkt.capture_ts_us,
                    pkt.stream_id,
                    pkt.is_idr,
                    pkt.has_codec_config,
                    &pkt.payload,
                    &profile,
                    fec_permille,
                    |header, shard_payload| {
                        let inner_hdr = header.encode();
                        let mut flags = 0u16;
                        if pkt.is_idr {
                            flags |= outer_flags::IS_KEYFRAME;
                        }
                        if (header.media_flags & video_flags::IS_PARITY) != 0 {
                            flags |= outer_flags::IS_FEC_PARITY;
                        }
                        if (header.media_flags & video_flags::FRAME_END) != 0 {
                            flags |= outer_flags::END_OF_FRAME;
                        }

                        {
                            let c = cipher_guard.get_or_insert_with(|| cipher.lock().unwrap());
                            let _ = c.seal_parts_into(
                                UdpPacketType::EncryptedData,
                                flags,
                                &inner_hdr,
                                shard_payload,
                                &mut burst_bufs[burst_len],
                            )?;
                        }
                        burst_len += 1;
                        shards_sent += 1;

                        if burst_len == BURST_CAP {
                            drop(cipher_guard.take());
                            flush_burst(&burst_bufs, burst_len);
                            burst_len = 0;

                            // Sub-millisecond token-bucket pacing (accurate to ~10µs on OS thread)
                            if total_pace_window_us > 0 && est_shards > 0 {
                                let target_us = (total_pace_window_us * shards_sent)
                                    / (est_shards as u64).max(1);
                                let target = Duration::from_micros(target_us);
                                while frame_start.elapsed() < target {
                                    let rem = target.saturating_sub(frame_start.elapsed());
                                    if rem > Duration::from_micros(250) {
                                        std::thread::sleep(Duration::from_micros(100));
                                    } else {
                                        std::thread::yield_now();
                                    }
                                }
                            }
                        }
                        Ok(())
                    },
                );
                drop(cipher_guard);
                if let Err(e) = encode_res {
                    tracing::warn!(
                        error = %e,
                        stream_id = pkt.stream_id,
                        frame_id,
                        max_udp = profile.max_udp_payload_bytes,
                        shard_bytes = profile.video_shard_bytes,
                        "FEC frame encoding failed"
                    );
                }

                if burst_len > 0 {
                    flush_burst(&burst_bufs, burst_len);
                }
            }
        })
        .ok();

    VideoPacerHandle { stop_flag, join }
}

fn apply_discrete_event(
    arbiter: &crate::control_arbiter::ControlArbiter,
    session_id: u64,
    event: DiscreteEventKind,
) {
    match event {
        DiscreteEventKind::Key { hid_usage, pressed } => {
            arbiter.inject_key(session_id, hid_usage, pressed);
        }
        DiscreteEventKind::MouseButton { button, pressed } => {
            let btn = match button {
                1 => MouseButton::Left,
                2 => MouseButton::Middle,
                3 => MouseButton::Right,
                4 => MouseButton::SideBack,
                _ => MouseButton::SideForward,
            };
            arbiter.inject_mouse_button(session_id, btn, pressed);
        }
        DiscreteEventKind::GamepadButtons { slot, button_mask } => {
            arbiter.update_pad(session_id, slot, |st| st.buttons = button_mask);
        }
    }
}

fn build_host_capabilities(shared: &ServerShared) -> Capabilities {
    let codecs = shared
        .video_factory
        .probe_encoder_capabilities()
        .into_iter()
        .map(|c| VideoCodecCapability {
            codec: match c.codec {
                VideoCodec::H264 => proto::VideoCodec::H264 as i32,
                VideoCodec::Hevc => proto::VideoCodec::Hevc as i32,
                VideoCodec::Av1 => proto::VideoCodec::Av1 as i32,
            },
            max_width: c.max_width,
            max_height: c.max_height,
            max_fps: c.max_fps,
            supports_yuv444: c.supports_yuv444,
            supports_hdr10: c.supports_hdr10,
            hardware_accelerated: c.hardware_accelerated,
            supports_sw_yuv444: c.supports_sw_yuv444,
        })
        .collect();

    let audio_layouts = if shared.audio_enabled {
        vec![
            proto::AudioChannelLayout::Stereo20 as i32,
            proto::AudioChannelLayout::Surround51 as i32,
            proto::AudioChannelLayout::Surround71 as i32,
        ]
    } else {
        vec![proto::AudioChannelLayout::Stereo20 as i32]
    };

    let gp_ok = shared.gamepad.is_supported();
    Capabilities {
        min_protocol_version: u32::from(PROTOCOL_VERSION),
        max_protocol_version: u32::from(PROTOCOL_VERSION),
        video_codecs: codecs,
        audio_layouts,
        supports_voice_uplink_opus: shared.audio_enabled,
        supports_aec3: shared.audio_enabled,
        supports_asr_text_inject: true,
        supports_relative_mouse: true,
        max_gamepads: if gp_ok {
            u32::from(shared.gamepad.max_slots())
        } else {
            0
        },
        supports_gamepad_haptics: gp_ok,
        supports_gamepad_gyro: gp_ok,
        supports_clipboard_lazy_fetch: shared.clipboard.is_some(),
        clipboard_max_chunk_bytes: 32_768,
        supports_virtual_display: shared.virtual_display.is_supported(),
        supports_webrtc_str0m: shared.webrtc.is_enabled(),
        supports_virtual_camera: shared.virtual_camera.is_supported(),
        supports_file_transfer: shared
            .admin_state
            .settings
            .read()
            .unwrap()
            .file_transfer_enabled,
        max_file_transfer_mb: shared.admin_state.settings.read().unwrap().file_max_mb,
        supports_remote_power: true,
        supports_host_speaker_mute: true,
        supports_multi_stream: true,
        supports_file_browser: true,
        supports_privacy_mode: shared.privacy.is_supported(),
        supports_unattended_password: true,
        supports_chat: true,
        supports_whiteboard: true,
        supports_session_resume: true,
        supports_relay_roaming: true,
        supports_high_res_scroll: true,
        supports_constant_fps: true,
        supports_graceful_disconnect: true,
        supports_control_handoff: true,
        supports_cursor_capture_state: true,
    }
}

/// Enforce Host administrator link overrides (`link_profile_override`, `mtu_override`,
/// `max_bitrate_kbps`, manual FEC parity floor) on both initial handshakes and mid-session
/// `PathMigrationOffer` updates.
pub(crate) fn apply_host_link_policy(profile: &mut LinkProfile, hset: &PersistedHostSettings) {
    match hset.link_profile_override.as_str() {
        "lan" => *profile = LinkProfile::lan_direct(),
        "tailscale_p2p" => *profile = LinkProfile::tailscale_p2p(),
        "tailscale_derp" => {
            *profile = LinkProfile::tailscale_derp(profile.derp_region.clone());
        }
        "relay_p2p" => *profile = LinkProfile::relay_p2p(),
        "relay_tunnel" => {
            *profile = LinkProfile::relay_tunnel(profile.derp_region.clone());
        }
        _ => {}
    }
    if let Some(mtu) = hset.mtu_override {
        let clamped = usize::from(mtu).min(profile.max_udp_payload_bytes);
        profile.set_max_udp_payload_bytes(clamped);
    }
    profile.limit_bitrate_kbps(hset.max_bitrate_kbps);
    if hset.fec_mode == "manual" {
        let min_permille = (hset.fec_min_parity_percent.clamp(0, 50) * 10) as u16;
        profile.base_fec_ratio_permille = min_permille;
        profile.max_fec_ratio_permille = profile.max_fec_ratio_permille.max(min_permille);
    }
}

fn audio_cfg_from_proto(
    p: Option<&proto::AudioStreamConfig>,
    profile: &LinkProfile,
) -> AudioCaptureConfig {
    let default_ms = if profile.kind == LinkProfileKind::LanDirect {
        5
    } else {
        10
    };
    let Some(p) = p else {
        return AudioCaptureConfig {
            layout: AudioChannelLayout::Stereo20,
            sample_rate_hz: 48_000,
            frame_duration_ms: default_ms,
            bitrate_kbps: 192,
            preferred_device: None,
        };
    };
    let layout = match proto::AudioChannelLayout::try_from(p.layout) {
        Ok(proto::AudioChannelLayout::Surround51) => AudioChannelLayout::Surround51,
        Ok(proto::AudioChannelLayout::Surround71) => AudioChannelLayout::Surround71,
        _ => AudioChannelLayout::Stereo20,
    };
    let default_br = match layout {
        AudioChannelLayout::Stereo20 => 192,
        AudioChannelLayout::Surround51 => 384,
        AudioChannelLayout::Surround71 => 512,
    };
    AudioCaptureConfig {
        layout,
        sample_rate_hz: 48_000,
        frame_duration_ms: if p.frame_duration_ms == 5
            || p.frame_duration_ms == 10
            || p.frame_duration_ms == 20
        {
            p.frame_duration_ms as u16
        } else {
            default_ms
        },
        bitrate_kbps: if p.bitrate_kbps > 0 {
            p.bitrate_kbps.clamp(64, 512)
        } else {
            default_br
        },
        preferred_device: None,
    }
}

fn session_permissions_to_proto(p: SessionPermissions) -> proto::SessionPermissionsUpdate {
    proto::SessionPermissionsUpdate {
        allow_keyboard_mouse: p.allow_keyboard_mouse,
        allow_gamepad: p.allow_gamepad,
        allow_clipboard: p.allow_clipboard,
        allow_file_transfer: p.allow_file_transfer,
        allow_remote_power: p.allow_remote_power,
        view_only: p.view_only,
    }
}

fn control_state_to_proto(s: &crate::ControlStateSnapshot) -> proto::ControlStateUpdate {
    proto::ControlStateUpdate {
        controller_session_id: s.controller_session_id,
        controller_name: s.controller_name.clone(),
        your_role: s.your_role as i32,
        connected_clients: s.connected_clients,
        observer_count: s.observer_count,
        handoff_available: s.handoff_available,
        pending_handoff_request_id: s.pending_handoff_request_id,
        pending_requester_name: s.pending_requester_name.clone(),
    }
}

fn video_cfg_to_proto(cfg: &StreamVideoConfig) -> proto::VideoStreamConfig {
    proto::VideoStreamConfig {
        display_id: cfg.display_id,
        width: cfg.width,
        height: cfg.height,
        fps: cfg.fps,
        codec: match cfg.codec {
            VideoCodec::H264 => proto::VideoCodec::H264 as i32,
            VideoCodec::Hevc => proto::VideoCodec::Hevc as i32,
            VideoCodec::Av1 => proto::VideoCodec::Av1 as i32,
        },
        chroma: match cfg.chroma {
            ChromaSubsampling::Yuv444 => proto::ChromaSubsampling::Yuv444 as i32,
            ChromaSubsampling::Yuv420 => proto::ChromaSubsampling::Yuv420 as i32,
        },
        color_space: match cfg.color_space {
            ColorSpace::Bt2020Hdr10 => proto::ColorSpace::Bt2020Hdr10 as i32,
            ColorSpace::Bt709Sdr => proto::ColorSpace::Bt709Sdr as i32,
        },
        target_bitrate_kbps: cfg.target_bitrate_kbps,
        intra_refresh: cfg.intra_refresh,
        static_frame_downclock: cfg.static_frame_downclock,
        constant_fps: cfg.constant_fps,
    }
}

fn audio_cfg_to_proto(cfg: &AudioCaptureConfig) -> proto::AudioStreamConfig {
    proto::AudioStreamConfig {
        layout: match cfg.layout {
            AudioChannelLayout::Stereo20 => proto::AudioChannelLayout::Stereo20 as i32,
            AudioChannelLayout::Surround51 => proto::AudioChannelLayout::Surround51 as i32,
            AudioChannelLayout::Surround71 => proto::AudioChannelLayout::Surround71 as i32,
        },
        sample_rate_hz: cfg.sample_rate_hz,
        frame_duration_ms: u32::from(cfg.frame_duration_ms),
        bitrate_kbps: cfg.bitrate_kbps,
    }
}

fn display_to_proto(d: &DisplayInfo) -> proto::DisplayInfo {
    proto::DisplayInfo {
        display_id: d.display_id,
        name: d.name.clone(),
        width: d.width,
        height: d.height,
        refresh_mhz: d.refresh_mhz,
        primary: d.primary,
        hdr_capable: d.hdr_capable,
        virtual_display: d.virtual_display,
    }
}

fn link_profile_update(profile: &LinkProfile) -> ControlEnvelope {
    ControlEnvelope {
        payload: Some(control_envelope::Payload::LinkProfileUpdate(
            proto::LinkProfileUpdate {
                profile: proto_from_link_kind(profile.kind) as i32,
                max_udp_payload_bytes: profile.max_udp_payload_bytes as u32,
                recommended_bitrate_kbps: profile.max_bitrate_kbps,
                fec_ratio_permille: u32::from(profile.base_fec_ratio_permille),
                mouse_coalesce_us: profile.mouse_coalesce_us,
                derp_region: profile.derp_region.clone().unwrap_or_default(),
            },
        )),
    }
}

fn profile_from_proto(kind: proto::LinkProfileKind, derp_region: Option<String>) -> LinkProfile {
    match kind {
        proto::LinkProfileKind::TailscaleP2p => LinkProfile::tailscale_p2p(),
        proto::LinkProfileKind::RelayP2p => LinkProfile::relay_p2p(),
        proto::LinkProfileKind::TailscaleDerp => LinkProfile::tailscale_derp(derp_region),
        proto::LinkProfileKind::RelayTunnel => LinkProfile::relay_tunnel(derp_region),
        _ => LinkProfile::lan_direct(),
    }
}

fn proto_from_link_kind(kind: LinkProfileKind) -> proto::LinkProfileKind {
    match kind {
        LinkProfileKind::LanDirect => proto::LinkProfileKind::LanDirect,
        LinkProfileKind::TailscaleP2p => proto::LinkProfileKind::TailscaleP2p,
        LinkProfileKind::RelayP2p => proto::LinkProfileKind::RelayP2p,
        LinkProfileKind::TailscaleDerp => proto::LinkProfileKind::TailscaleDerp,
        LinkProfileKind::RelayTunnel => proto::LinkProfileKind::RelayTunnel,
    }
}

fn video_cfg_from_proto(
    p: Option<&proto::VideoStreamConfig>,
    profile: &LinkProfile,
) -> StreamVideoConfig {
    let Some(p) = p else {
        return prismlink_media_common::ScenePreset::FpsEsports.build_video_config(0, profile);
    };
    StreamVideoConfig {
        display_id: p.display_id,
        width: p.width.clamp(320, 7680) & !1,
        height: p.height.clamp(240, 4320) & !1,
        fps: p.fps.clamp(15, 360),
        codec: match proto::VideoCodec::try_from(p.codec) {
            Ok(proto::VideoCodec::H264) => VideoCodec::H264,
            Ok(proto::VideoCodec::Av1) => VideoCodec::Av1,
            _ => VideoCodec::Hevc,
        },
        chroma: match proto::ChromaSubsampling::try_from(p.chroma) {
            Ok(proto::ChromaSubsampling::Yuv444) => ChromaSubsampling::Yuv444,
            _ => ChromaSubsampling::Yuv420,
        },
        color_space: match proto::ColorSpace::try_from(p.color_space) {
            Ok(proto::ColorSpace::Bt2020Hdr10) => ColorSpace::Bt2020Hdr10,
            _ => ColorSpace::Bt709Sdr,
        },
        target_bitrate_kbps: p
            .target_bitrate_kbps
            .clamp(profile.min_bitrate_kbps, profile.max_bitrate_kbps),
        intra_refresh: p.intra_refresh,
        static_frame_downclock: if p.constant_fps {
            false
        } else {
            p.static_frame_downclock
        },
        constant_fps: p.constant_fps,
    }
}

/// Strict security gating predicate for bidirectional opt-in lock-screen auto-unlock (Scheme B).
///
/// Guarantees an unpaired client, a view-only session, or a session where EITHER Host or Client
/// has not explicitly enabled `auto_unlock_on_connect` NEVER unlocks the OS lock screen.
pub(crate) fn should_auto_unlock_session(
    host_opt_in: bool,
    client_opt_in: bool,
    already_paired_trusted: bool,
    permissions: SessionPermissions,
) -> bool {
    host_opt_in
        && client_opt_in
        && already_paired_trusted
        && !permissions.view_only
        && permissions.allow_keyboard_mouse
}

/// Debounces raw OS cursor visibility/confinement probes for `SmartHybrid` Office <-> Game mode
/// switching and filters out OS "hide pointer while typing" (Windows / macOS) so normal typing
/// never triggers rapid relative-mode lock/unlock storms.
#[derive(Debug, Default)]
struct CursorCaptureHysteresis {
    settled: Option<crate::CursorCaptureSnapshot>,
    candidate_locked: Option<bool>,
    candidate_streak: u8,
}

impl CursorCaptureHysteresis {
    const CONFIRM_SAMPLES: u8 = 2;
    const TYPING_HIDE_WINDOW_MS: u64 = 1_500;

    fn reset(&mut self) {
        self.settled = None;
        self.candidate_locked = None;
        self.candidate_streak = 0;
    }

    fn observe(
        &mut self,
        snap: crate::CursorCaptureSnapshot,
        now_ms: u64,
        last_key_ms: u64,
        last_mouse_ms: u64,
    ) -> Option<crate::CursorCaptureSnapshot> {
        let settled_locked = self.settled.is_some_and(|s| s.pointer_locked_or_hidden);
        // Filter OS "hide pointer while typing" (Windows/macOS hide cursor on keystroke and
        // immediately unhide on next mouse motion). Only suppress when transitioning from unlocked
        // -> hidden-unconfined while the latest input was a recent keystroke with no subsequent
        // mouse movement confirming the cursor stays hidden.
        if !settled_locked
            && snap.pointer_locked_or_hidden
            && !snap.cursor_visible
            && !snap.cursor_confined
            && last_key_ms > 0
            && now_ms.saturating_sub(last_key_ms) <= Self::TYPING_HIDE_WINDOW_MS
            && last_mouse_ms <= last_key_ms
        {
            self.candidate_locked = None;
            self.candidate_streak = 0;
            return None;
        }

        if self.settled.is_none() {
            self.settled = Some(snap);
            self.candidate_locked = None;
            self.candidate_streak = 0;
            return Some(snap);
        }

        if settled_locked == snap.pointer_locked_or_hidden {
            self.candidate_locked = None;
            self.candidate_streak = 0;
            return None;
        }

        if self.candidate_locked == Some(snap.pointer_locked_or_hidden) {
            self.candidate_streak = self.candidate_streak.saturating_add(1);
        } else {
            self.candidate_locked = Some(snap.pointer_locked_or_hidden);
            self.candidate_streak = 1;
        }

        if self.candidate_streak >= Self::CONFIRM_SAMPLES {
            self.settled = Some(snap);
            self.candidate_locked = None;
            self.candidate_streak = 0;
            Some(snap)
        } else {
            None
        }
    }
}

#[test]
fn video_frame_ids_survive_encoder_and_pacer_replacement_without_hiding_drops() {
    let wire = AtomicU32::default();
    let mut source = None;
    // Joining an existing shared encoder, then skipping two stale frames.
    assert_eq!(next_wire_frame(&wire, &mut source, 517), 1);
    assert_eq!(next_wire_frame(&wire, &mut source, 520), 4);
    // New display on the existing pacer, then another reset at the same ID.
    assert_eq!(next_wire_frame(&wire, &mut source, 1), 5);
    assert_eq!(next_wire_frame(&wire, &mut source, 1), 6);
    // Moving to a different encoder replaces the pacer, not the receive window.
    let mut replacement = None;
    assert_eq!(next_wire_frame(&wire, &mut replacement, 640), 7);
    assert_eq!(next_wire_frame(&wire, &mut replacement, 641), 8);
}

#[tokio::test]
async fn clipboard_revocation_drops_queued_request_and_allows_fresh_fetch() {
    let (writer, mut reader) = tokio::io::duplex(1024);
    let (epoch, policy) = tokio::sync::watch::channel(Some(1));
    let fetcher = SessionClipboardLazyFetcher {
        tcp_tx: Arc::new(AsyncMutex::new(writer)),
        pending: Arc::new(Mutex::new(HashMap::new())),
        clip_engine: Arc::new(Mutex::new(ClipboardSyncEngine::new())),
        policy: Some(policy),
    };
    tokio::time::timeout(Duration::from_secs(3), async {
        let held = fetcher.tcp_tx.lock().await;
        let mut queued = fetcher.fetch_mime(8, "text/plain");
        tokio::select! {
            biased;
            _ = &mut queued => panic!("request completed before obtaining the writer"),
            _ = tokio::task::yield_now() => {}
        }
        assert_eq!(fetcher.pending.lock().unwrap().len(), 1);
        epoch.send_replace(None);
        epoch.send_replace(Some(2));
        drop(held);
        assert!(queued.await.is_err());
        assert!(fetcher.pending.lock().unwrap().is_empty());
        let respond = async {
            let frame = read_tcp_mux_frame_limited(&mut reader, 1024).await.unwrap();
            assert!(matches!(
                ControlEnvelope::decode(frame.payload).unwrap().payload,
                Some(control_envelope::Payload::ClipboardFetchRequest(req)) if req.offer_id == 9
            ));
            let data = fetcher
                .clip_engine
                .lock()
                .unwrap()
                .ingest_lazy_chunk(9, "text/plain", 0, 2, b"ok", true)
                .unwrap()
                .unwrap();
            let mut waiters = fetcher
                .pending
                .lock()
                .unwrap()
                .remove(&(9, "text/plain".into()))
                .unwrap();
            waiters.pop().unwrap().send(Ok(data)).unwrap();
        };
        let (fresh, ()) = tokio::join!(fetcher.fetch_mime(9, "text/plain"), respond);
        assert_eq!(fresh.unwrap().as_ref(), b"ok");
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn clipboard_revocation_finishes_shared_frame_and_discards_late_chunks() {
    use tokio::io::AsyncReadExt;
    // Force a partial write, then revoke between the first and second header byte.
    let (writer, mut reader) = tokio::io::duplex(1);
    let (epoch, policy) = tokio::sync::watch::channel(Some(1));
    let fetcher = Arc::new(SessionClipboardLazyFetcher {
        tcp_tx: Arc::new(AsyncMutex::new(writer)),
        pending: Arc::new(Mutex::new(HashMap::new())),
        clip_engine: Arc::new(Mutex::new(ClipboardSyncEngine::new())),
        policy: Some(policy),
    });
    let request = {
        let fetcher = fetcher.clone();
        tokio::spawn(async move { fetcher.fetch_mime(7, "text/plain").await })
    };
    tokio::time::timeout(Duration::from_secs(3), async {
        let first = reader.read_u8().await.unwrap();
        epoch.send_replace(None);
        epoch.send_replace(Some(2));
        let prefix = [first];
        let mut stream = prefix.as_slice().chain(&mut reader);
        let frame = read_tcp_mux_frame_limited(&mut stream, 1024).await.unwrap();
        assert_eq!(frame.channel, ChannelId::Clipboard);
        assert!(
            matches!(ControlEnvelope::decode(frame.payload).unwrap().payload,
            Some(control_envelope::Payload::ClipboardFetchRequest(req)) if req.offer_id == 7)
        );
        assert!(request.await.unwrap().is_err());
        assert!(fetcher.pending.lock().unwrap().is_empty());
        assert!(
            fetcher
                .clip_engine
                .lock()
                .unwrap()
                .ingest_lazy_chunk(7, "text/plain", 0, 1, b"x", true)
                .is_err()
        );
        // A subsequent frame must remain decodable on the same connection.
        let next = TcpMuxFrame::new(ChannelId::Clipboard, Bytes::from_static(b"next"));
        let mut writer = fetcher.tcp_tx.lock().await;
        let (sent, received) = tokio::join!(
            write_tcp_mux_frame(&mut *writer, &next),
            read_tcp_mux_frame_limited(&mut reader, 1024)
        );
        sent.unwrap();
        assert_eq!(received.unwrap().payload, next.payload);
    })
    .await
    .unwrap();
}

#[cfg(test)]
mod auto_unlock_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    struct CountingUnlocker(AtomicUsize);
    impl SessionUnlocker for CountingUnlocker {
        fn unlock_active_session(&self) -> Result<bool, HostError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        }
    }

    #[test]
    fn auto_unlock_gating_strictly_requires_opt_in_paired_and_full_control() {
        let full = SessionPermissions::default();
        let view_only = SessionPermissions::view_only_preset();
        let no_kbm = SessionPermissions {
            allow_keyboard_mouse: false,
            ..SessionPermissions::default()
        };

        // Host disabled -> NEVER unlocks
        assert!(!should_auto_unlock_session(false, true, true, full));
        // Client disabled -> NEVER unlocks
        assert!(!should_auto_unlock_session(true, false, true, full));
        // Unpaired / first-time PIN / ephemeral -> NEVER unlocks
        assert!(!should_auto_unlock_session(true, true, false, full));
        // View-only -> NEVER unlocks
        assert!(!should_auto_unlock_session(true, true, true, view_only));
        // No keyboard/mouse control -> NEVER unlocks
        assert!(!should_auto_unlock_session(true, true, true, no_kbm));
        // Mutual Host + Client opt-in + already paired + full control -> ALLOWED
        assert!(should_auto_unlock_session(true, true, true, full));

        let unlocker = CountingUnlocker(AtomicUsize::new(0));
        assert!(unlocker.unlock_active_session().unwrap());
        assert_eq!(unlocker.0.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn low_host_bitrate_ceiling_preserves_abr_and_preset_ranges_on_every_path() {
        for mut profile in [
            LinkProfile::lan_direct(),
            LinkProfile::tailscale_p2p(),
            LinkProfile::tailscale_derp(None),
            LinkProfile::relay_p2p(),
            LinkProfile::relay_tunnel(None),
        ] {
            let mut abr = AbrController::new_with_initial_bitrate(profile.clone(), 80_000);
            let settings = PersistedHostSettings {
                max_bitrate_kbps: 1_000,
                ..Default::default()
            };
            apply_host_link_policy(&mut profile, &settings);
            assert_eq!(profile.min_bitrate_kbps, 1_000);
            assert_eq!(profile.default_bitrate_kbps, 1_000);
            assert_eq!(profile.max_bitrate_kbps, 1_000);
            abr.set_link_profile(profile);
            assert_eq!(abr.current_bitrate_kbps(), 1_000);
        }
    }

    #[test]
    fn host_link_policy_clamps_path_migration_profile_mtu_bitrate_and_fec() {
        let hset = PersistedHostSettings {
            link_profile_override: "tailscale_p2p".to_owned(),
            mtu_override: Some(1150),
            max_bitrate_kbps: 25_000,
            fec_mode: "manual".to_owned(),
            fec_min_parity_percent: 20,
            ..PersistedHostSettings::default()
        };

        // Client attempts to escalate to 150 Mbps LAN Direct via PathMigrationOffer.
        let mut prof = LinkProfile::lan_direct();
        apply_host_link_policy(&mut prof, &hset);
        assert_eq!(prof.kind, LinkProfileKind::TailscaleP2p);
        assert_eq!(prof.max_udp_payload_bytes, 1150);
        assert_eq!(prof.max_bitrate_kbps, 25_000);
        assert_eq!(prof.base_fec_ratio_permille, 200);
    }

    #[test]
    fn cursor_capture_hysteresis_filters_typing_hide_and_single_frame_flicker() {
        let visible = crate::CursorCaptureSnapshot {
            pointer_locked_or_hidden: false,
            cursor_visible: true,
            cursor_confined: false,
        };
        let hidden_unconfined = crate::CursorCaptureSnapshot {
            pointer_locked_or_hidden: true,
            cursor_visible: false,
            cursor_confined: false,
        };
        let hidden_confined = crate::CursorCaptureSnapshot {
            pointer_locked_or_hidden: true,
            cursor_visible: false,
            cursor_confined: true,
        };

        let mut h = CursorCaptureHysteresis::default();
        // Initial sample settles immediately
        assert_eq!(h.observe(visible, 100, 0, 0), Some(visible));
        // Duplicate settled state does not re-emit
        assert_eq!(h.observe(visible, 150, 0, 0), None);
        // Typing-induced cursor hide (key at t=200, no newer mouse motion) is suppressed
        assert_eq!(h.observe(hidden_unconfined, 250, 200, 100), None);
        assert_eq!(h.observe(hidden_unconfined, 300, 200, 100), None);
        // Once mouse moves after keystroke AND cursor stays hidden for 2 samples -> switches!
        assert_eq!(h.observe(hidden_unconfined, 350, 200, 320), None);
        assert_eq!(
            h.observe(hidden_unconfined, 400, 200, 320),
            Some(hidden_unconfined)
        );
        // Single-frame flicker back to visible is ignored
        assert_eq!(h.observe(visible, 450, 200, 320), None);
        assert_eq!(h.observe(hidden_unconfined, 500, 200, 320), None);
        // Sustained 2-sample return to visible unlocks cleanly
        assert_eq!(h.observe(visible, 550, 200, 320), None);
        assert_eq!(h.observe(visible, 600, 200, 320), Some(visible));
        // Confined FPS game lock STILL triggers even right after a keypress (e.g. Esc -> back to game)
        assert_eq!(h.observe(hidden_confined, 650, 620, 320), None);
        assert_eq!(
            h.observe(hidden_confined, 700, 620, 320),
            Some(hidden_confined)
        );
    }
}
