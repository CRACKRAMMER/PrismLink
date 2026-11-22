use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use prismlink_media_common::{
    AbrController, AudioCaptureConfig, AudioChannelLayout, AudioPcmFrame, CAMERA_WIRE_CODEC_H264,
    CAMERA_WIRE_CODEC_RAW_I420, CameraFrameI420, CameraUplinkReassembler, ChromaSubsampling,
    ClipboardFormatMeta, ClipboardOfferMeta, ClipboardSyncEngine, ColorSpace, DisplayInfo,
    EncodedAudioPacket, EncodedPacket, FILE_TRANSFER_CHUNK_BYTES, FileRatePacer,
    GamepadHapticsEvent, GamepadKind, GamepadState, HighFreqInputRecord, IncomingFileReceiver,
    LocalClipboardDecision, MouseButton, NetworkTelemetry, OpusAudioDecoder, OpusAudioEncoder,
    StreamVideoConfig, VideoCodec, VirtualMicConfig, decode_audio_datagram, decode_high_freq_batch,
    encode_audio_datagram, encode_haptics_datagram, sha256_file,
};
use prismlink_net::{
    MdnsDiscoveryProvider, PeerTrustPolicy, RECOMMENDED_UDP_BUF_BYTES, TailscaleLocalApi,
    bind_tuned_udp_socket, build_tls13_server_config, detect_primary_lan_mac,
    export_udp_session_secrets, extract_peer_ed25519_identity, handle_probe_datagram,
    read_tcp_mux_frame, write_tcp_mux_frame,
};
use prismlink_protocol::proto::{
    self, AuthStatus, Capabilities, ClientHello, ControlEnvelope, HostHello, NegotiatedSession,
    RemotePowerAction, SpecialKeyAction, VideoCodecCapability, client_auth_claim, control_envelope,
};
use prismlink_protocol::{
    ChannelId, DiscreteEventKind, DiscreteInputReceiver, IdentityKeypair, LinkProfile,
    LinkProfileKind, NodeId, OuterHeader, PROTOCOL_VERSION, SessionRole, TcpMuxFrame,
    UdpCipherSession, UdpPacketType, VideoFrameFecEncoder, negotiate_capabilities, outer_flags,
    video_flags,
};
use prost::Message;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{Mutex as AsyncMutex, mpsc, watch};
use tokio_rustls::TlsAcceptor;
use tracing::{debug, info, warn};

use crate::admin_http::{
    ActiveNativeSessionEntry, ActiveSessionInfo, DynamicWebRtcProxy, HostAdminHandle,
    HostAdminState, NetworkRebindRequest, build_admin_state, start_admin_http_server,
    unix_now_secs,
};
use crate::config::HostConfig;
use crate::error::HostError;
use crate::hooks::{HookContext, run_lifecycle_hook};
use crate::host_settings::{
    PersistedHostSettings, default_admin_session_path, default_host_settings_path,
};
use crate::identity_store::load_or_create_identity;
use crate::pairing::{ActivePinChallenge, AuthClaim, AuthDecision, PairingManager, TrustStore};
use crate::power::{HostSpeakerMuteGuard, execute_remote_power_action, lock_host_session};
use crate::runtime::{MediaThreadHandle, spawn_video_media_thread};
use crate::traits::{
    AudioBackend, AudioStreamHandle, ClipboardBackend, ClipboardLazyFetcher, CreatedVirtualDisplay,
    GamepadInjector, InputInjector, NoopVirtualCameraBackend, PlatformHealthItem,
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

type SessionRegistry = Arc<RwLock<HashMap<u64, mpsc::Sender<(Bytes, SocketAddr)>>>>;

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
    virtual_display: Arc<dyn VirtualDisplayBackend>,
    virtual_camera: Arc<dyn VirtualCameraBackend>,
    health_checks: Vec<PlatformHealthItem>,
    webrtc: Arc<dyn WebRtcGatewayHook>,
    pairing: Arc<Mutex<PairingManager>>,
}

impl HostServer {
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
            virtual_display: Arc::new(DisabledVirtualDisplayBackend),
            virtual_camera: Arc::new(NoopVirtualCameraBackend),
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

    pub fn with_virtual_display(mut self, virtual_display: Arc<dyn VirtualDisplayBackend>) -> Self {
        self.virtual_display = virtual_display;
        self
    }

    pub fn with_virtual_camera(mut self, virtual_camera: Arc<dyn VirtualCameraBackend>) -> Self {
        self.virtual_camera = virtual_camera;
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
            info!(
                pin = %challenge.pin,
                qr = %challenge.qr_payload,
                "Active 60s pairing PIN issued"
            );
        }

        let os_label = match self.platform_os {
            proto::PlatformOs::Linux => "linux",
            proto::PlatformOs::Windows => "windows",
            proto::PlatformOs::Macos => "macos",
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
        let (shutdown_tx, mut shutdown_rx) = watch::channel(false);

        let spawn_udp_demux = |sock: Arc<UdpSocket>,
                               udp_sessions: SessionRegistry,
                               mut stop_rx: watch::Receiver<bool>| {
            tokio::spawn(async move {
                let mut buf = vec![0u8; 2048];
                loop {
                    tokio::select! {
                        _ = stop_rx.changed() => break,
                        res = sock.recv_from(&mut buf) => {
                            let Ok((n, from)) = res else { continue };
                            let pkt = &buf[..n];
                            let Ok(outer) = OuterHeader::decode(pkt) else { continue };
                            match outer.pkt_type {
                                UdpPacketType::ProbePing => {
                                    let _ = handle_probe_datagram(&sock, pkt, from).await;
                                }
                                UdpPacketType::EncryptedData | UdpPacketType::EncryptedKeepalive => {
                                    let tx = {
                                        udp_sessions.read().unwrap().get(&outer.session_id).cloned()
                                    };
                                    if let Some(tx) = tx {
                                        let _ = tx.try_send((Bytes::copy_from_slice(pkt), from));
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
        let mut udp_demux_task =
            spawn_udp_demux(udp_sock_init, sessions.clone(), udp_demux_stop_rx);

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
                self.clipboard.clone(),
                self.pairing.clone(),
            )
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

        let settings_path = self
            .config
            .settings_path
            .clone()
            .unwrap_or_else(default_host_settings_path);
        let session_file_path = self
            .config
            .admin_session_path
            .clone()
            .unwrap_or_else(default_admin_session_path);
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
            self.clipboard.clone(),
            self.virtual_display.clone(),
            self.virtual_camera.clone(),
            self.health_checks.clone(),
            initial_webrtc_gw,
            running_webrtc,
            dynamic_webrtc_proxy,
            shutdown_tx.clone(),
        );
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
            clipboard: self.clipboard,
            virtual_display: self.virtual_display,
            virtual_camera: self.virtual_camera,
            health_checks: self.health_checks,
            webrtc: webrtc_hook,
            pairing: self.pairing.clone(),
            admin_state,
            udp_sock: udp_sock_slot,
            sessions,
            tailscale_api: TailscaleLocalApi::default(),
        });

        let pairing_ret = self.pairing.clone();
        let accept_shutdown_tx = shutdown_tx.clone();
        let join = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        let _ = udp_demux_stop_tx.send(true);
                        udp_demux_task.abort();
                        if let Some(m) = mdns_guard.take() {
                            let _ = m.shutdown();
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
                            let actual_udp = shared
                                .udp_sock
                                .read()
                                .unwrap()
                                .local_addr()
                                .map(|a| a.port())
                                .unwrap_or(req.udp_port);

                            // Refresh mDNS advertisement with updated ports & host name
                            if let Some(old_m) = mdns_guard.take() {
                                let _ = old_m.shutdown();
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
                                    ).await {
                                        warn!(%peer_addr, error = %e, "client session terminated");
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
    virtual_display: Arc<dyn VirtualDisplayBackend>,
    virtual_camera: Arc<dyn VirtualCameraBackend>,
    health_checks: Vec<PlatformHealthItem>,
    webrtc: Arc<dyn WebRtcGatewayHook>,
    pairing: Arc<Mutex<PairingManager>>,
    admin_state: Arc<HostAdminState>,
    udp_sock: Arc<RwLock<Arc<UdpSocket>>>,
    sessions: SessionRegistry,
    tailscale_api: TailscaleLocalApi,
}

impl ServerShared {
    fn current_udp_sock(&self) -> Arc<UdpSocket> {
        self.udp_sock.read().unwrap().clone()
    }

    fn current_udp_port(&self) -> u16 {
        *self.admin_state.udp_port.read().unwrap()
    }
}

async fn handle_client_connection(
    tcp: TcpStream,
    peer_addr: SocketAddr,
    acceptor: TlsAcceptor,
    shared: Arc<ServerShared>,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<(), HostError> {
    let tls = acceptor
        .accept(tcp)
        .await
        .map_err(|e| HostError::Net(prismlink_net::NetError::Tls(e.to_string())))?;

    let (client_pubkey, client_node_id, secrets) = {
        let (_io, conn) = tls.get_ref();
        let certs = conn.peer_certificates().ok_or_else(|| {
            HostError::Net(prismlink_net::NetError::Certificate(
                "missing client Ed25519 certificate".into(),
            ))
        })?;
        let (pubkey, node_id) = extract_peer_ed25519_identity(&certs[0])?;
        let secrets = export_udp_session_secrets(conn)?;
        (pubkey, node_id, secrets)
    };

    let (mut tcp_rx, tcp_tx_raw) = tokio::io::split(tls);
    let tcp_tx = Arc::new(AsyncMutex::new(tcp_tx_raw));

    // Read Protobuf ClientHello on ChannelId::ControlSignaling
    let hello_frame = read_tcp_mux_frame(&mut tcp_rx).await?;
    if hello_frame.channel != ChannelId::ControlSignaling {
        return Err(HostError::Config(
            "first TCP frame must be ControlSignaling".into(),
        ));
    }
    let client_hello = ClientHello::decode(hello_frame.payload.as_ref())
        .map_err(prismlink_protocol::ProtocolError::from)?;

    // Optional Tailscale LocalAPI WhoIs lookup if peer connected over a Tailscale IP
    let (peer_whois, host_ts_uid) = if prismlink_net::prober::is_tailscale_cgnat_ip(peer_addr.ip())
    {
        let whois = shared.tailscale_api.whois(peer_addr).await.ok();
        let host_uid = shared
            .tailscale_api
            .status()
            .await
            .ok()
            .map(|s| s.self_user_id);
        (whois, host_uid)
    } else {
        (None, None)
    };

    let claim = match client_hello.auth.and_then(|a| a.method) {
        Some(client_auth_claim::Method::PairingPin(pin)) => AuthClaim::PairingPin(pin),
        Some(client_auth_claim::Method::TailscaleWhois(true)) => AuthClaim::TailscaleWhoIs,
        _ => AuthClaim::AlreadyPaired,
    };

    let auth_decision = {
        let mut mgr = shared.pairing.lock().unwrap();
        let decision = mgr.evaluate_client(
            Instant::now(),
            &client_pubkey,
            &client_hello.client_name,
            &claim,
            peer_whois.as_ref(),
            host_ts_uid,
        );
        if matches!(
            decision,
            AuthDecision::Accepted {
                newly_paired: true,
                ..
            }
        ) && let Err(e) = mgr
            .trust_store()
            .save_to_path(&shared.config.authorized_clients_path())
        {
            warn!(error = %e, "failed to persist newly paired client to authorized_clients.toml");
        }
        decision
    };

    let host_caps = build_host_capabilities(&shared);
    let displays = shared.video_factory.probe_displays().unwrap_or_default();

    let (auth_status, auth_message, negotiated_session, active_profile) = match auth_decision {
        AuthDecision::Accepted { via, .. } => {
            let client_caps = client_hello.capabilities.unwrap_or_default();
            let (neg_ver, effective_caps) = negotiate_capabilities(&client_caps, &host_caps)?;
            let mut profile = profile_from_proto(
                proto::LinkProfileKind::try_from(client_hello.detected_link_profile)
                    .unwrap_or(proto::LinkProfileKind::LanDirect),
                (!client_hello.tailscale_derp_region.is_empty())
                    .then_some(client_hello.tailscale_derp_region.clone()),
            );
            // Apply Host Sunshine-aligned overrides (Link Profile / MTU / Max Bitrate / Manual FEC floor)
            {
                let hset = shared.admin_state.settings.read().unwrap();
                match hset.link_profile_override.as_str() {
                    "lan" => profile = LinkProfile::lan_direct(),
                    "tailscale_p2p" => profile = LinkProfile::tailscale_p2p(),
                    "tailscale_derp" => {
                        profile = LinkProfile::tailscale_derp(profile.derp_region.clone());
                    }
                    _ => {}
                }
                if let Some(mtu) = hset.mtu_override {
                    profile.max_udp_payload_bytes =
                        usize::from(mtu).min(profile.max_udp_payload_bytes);
                }
                if profile.kind == LinkProfileKind::LanDirect {
                    profile.max_bitrate_kbps = hset.max_bitrate_kbps.clamp(1_000, 200_000);
                } else {
                    profile.max_bitrate_kbps = profile
                        .max_bitrate_kbps
                        .min(hset.max_bitrate_kbps.clamp(1_000, 200_000));
                }
                if hset.fec_mode == "manual" {
                    let min_permille = (hset.fec_min_parity_percent.clamp(0, 50) * 10) as u16;
                    profile.base_fec_ratio_permille = min_permille;
                    profile.max_fec_ratio_permille =
                        profile.max_fec_ratio_permille.max(min_permille);
                }
            }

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
    };

    let host_name_live = shared
        .admin_state
        .settings
        .read()
        .unwrap()
        .host_name
        .clone();
    let host_hello = HostHello {
        protocol_version: u32::from(PROTOCOL_VERSION),
        host_id: Bytes::copy_from_slice(shared.identity.node_id().as_bytes()),
        host_name: host_name_live,
        platform: shared.platform_os as i32,
        host_ed25519_pubkey: Bytes::copy_from_slice(&shared.identity.public_key_bytes()),
        auth_status: auth_status as i32,
        auth_message,
        session: negotiated_session,
    };

    // Register SessionID in the UDP router BEFORE sending HostHello so the client's immediate
    // post-handshake EncryptedKeepalive NAT punch can NEVER race ahead of session registration!
    let session_id = secrets.session_id;
    let udp_in_rx_opt = if active_profile.is_some() {
        let (udp_in_tx, udp_in_rx) = mpsc::channel::<(Bytes, SocketAddr)>(512);
        shared
            .sessions
            .write()
            .unwrap()
            .insert(session_id, udp_in_tx);
        Some(udp_in_rx)
    } else {
        None
    };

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
    let (file_send_tx, mut file_send_rx) = mpsc::unbounded_channel::<PathBuf>();
    let client_display_name = if client_hello.client_name.trim().is_empty() {
        client_node_id.short_fingerprint()
    } else {
        client_hello.client_name.clone()
    };
    let link_label = match initial_profile.kind {
        LinkProfileKind::LanDirect => "LanDirect",
        LinkProfileKind::TailscaleP2p => "TailscaleP2p",
        LinkProfileKind::TailscaleDerp => "TailscaleDerp",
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
                },
                kick_tx,
                file_send_tx,
            },
        );
    }

    let cipher = Arc::new(Mutex::new(UdpCipherSession::new(
        SessionRole::Host,
        &secrets,
        &initial_profile,
    )));
    let peer_udp_addr: Arc<RwLock<Option<SocketAddr>>> = Arc::new(RwLock::new(None));
    let active_profile_state = Arc::new(RwLock::new(initial_profile.clone()));
    let abr_state = Arc::new(Mutex::new(AbrController::new(initial_profile)));
    let abr_enabled = Arc::new(AtomicBool::new(true));

    // Spawn UDP input, voice uplink, camera uplink & migration task for this session
    let input_cipher = cipher.clone();
    let input_peer = peer_udp_addr.clone();
    let input_injector = shared.input.clone();
    let input_gamepad = shared.gamepad.clone();
    let input_vcam = shared.virtual_camera.clone();
    let input_settings = shared.admin_state.clone();
    let input_udp_sock = shared.current_udp_sock();
    let gamepad_states = Arc::new(Mutex::new([GamepadState::default(); 4]));
    let gp_states_in = gamepad_states.clone();
    let vmic_pcm_tx: Arc<Mutex<Option<crossbeam_channel::Sender<AudioPcmFrame>>>> =
        Arc::new(Mutex::new(None));
    let vmic_pcm_tx_in = vmic_pcm_tx.clone();
    let input_task = tokio::spawn(async move {
        let mut discrete_rx = DiscreteInputReceiver::new();
        let mut voice_dec: Option<OpusAudioDecoder> = None;
        let mut cam_reasm = CameraUplinkReassembler::default();
        while let Some((wire, from)) = udp_in_rx.recv().await {
            let decoded = {
                let mut c = input_cipher.lock().unwrap();
                c.open_packet(&wire)
            };
            let Ok((outer, plaintext)) = decoded else {
                continue;
            };

            // Transparent SessionID-based client UDP address registration & migration
            {
                let mut p = input_peer.write().unwrap();
                if *p != Some(from) {
                    debug!(
                        session_id = format_args!("0x{:016x}", outer.session_id),
                        new_addr = %from,
                        "registered/migrated client UDP address"
                    );
                    *p = Some(from);
                }
            }

            if outer.pkt_type == UdpPacketType::EncryptedKeepalive || plaintext.is_empty() {
                continue;
            }

            let (allow_km, allow_gp, allow_vcam) = {
                let s = input_settings.settings.read().unwrap();
                (
                    s.allow_keyboard_mouse,
                    s.allow_gamepad,
                    s.virtual_camera_enabled,
                )
            };

            match ChannelId::from_u8(plaintext[0]) {
                Ok(ChannelId::HighFreqInput) => {
                    if let Ok((_hdr, records)) = decode_high_freq_batch(&plaintext) {
                        for rec in records {
                            match rec {
                                HighFreqInputRecord::RelativeMouse { dx, dy } => {
                                    if allow_km {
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
                                        let nx = f32::from(norm_x_u16) / 65535.0;
                                        let ny = f32::from(norm_y_u16) / 65535.0;
                                        let _ = input_injector.move_mouse_absolute(
                                            nx,
                                            ny,
                                            u32::from(display_id),
                                        );
                                    }
                                }
                                HighFreqInputRecord::MouseScroll { dx, dy } => {
                                    if allow_km {
                                        let _ = input_injector
                                            .mouse_scroll(f32::from(dx), f32::from(dy));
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
                                        let snap = {
                                            let mut states = gp_states_in.lock().unwrap();
                                            let st = &mut states[slot as usize];
                                            st.left_stick_x = lx;
                                            st.left_stick_y = ly;
                                            st.right_stick_x = rx;
                                            st.right_stick_y = ry;
                                            st.left_trigger = lt;
                                            st.right_trigger = rt;
                                            *st
                                        };
                                        let _ = input_gamepad.update_state(slot, &snap);
                                    }
                                }
                                HighFreqInputRecord::GamepadImu { slot, gyro, accel } => {
                                    if allow_gp && (slot as usize) < 4 {
                                        let snap = {
                                            let mut states = gp_states_in.lock().unwrap();
                                            let st = &mut states[slot as usize];
                                            st.gyro_xyz = Some(gyro);
                                            st.accel_xyz = Some(accel);
                                            *st
                                        };
                                        let _ = input_gamepad.update_state(slot, &snap);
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
                                apply_discrete_event(
                                    &*input_injector,
                                    &*input_gamepad,
                                    &gp_states_in,
                                    ev.event,
                                );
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
                            let mut c = input_cipher.lock().unwrap();
                            c.seal_packet(UdpPacketType::EncryptedData, 0, &sack)
                        };
                        if let Ok((_, wire_ack)) = sealed {
                            let _ = input_udp_sock.send_to(&wire_ack, from).await;
                        }
                    }
                }
                Ok(ChannelId::VoiceUp) => {
                    if let Ok((_ch, pkt)) = decode_audio_datagram(&plaintext)
                        && let Some(tx) = vmic_pcm_tx_in.lock().unwrap().clone()
                    {
                        if voice_dec.is_none() {
                            voice_dec = OpusAudioDecoder::new(48_000, 1).ok();
                        }
                        if let Some(dec) = &mut voice_dec {
                            let samples = if pkt.dtx_silence || pkt.opus_payload.is_empty() {
                                vec![0.0f32; 480]
                            } else {
                                dec.decode_f32(&pkt.opus_payload, 960).unwrap_or_default()
                            };
                            if !samples.is_empty() {
                                let _ = tx.try_send(AudioPcmFrame {
                                    timestamp_48k: pkt.timestamp_48k,
                                    sample_rate_hz: 48_000,
                                    channels: 1,
                                    samples,
                                });
                            }
                        }
                    }
                }
                Ok(ChannelId::CameraUplink) => {
                    if allow_vcam && let Some(frame) = cam_reasm.push_datagram(&plaintext) {
                        if frame.codec_tag == CAMERA_WIRE_CODEC_RAW_I420 {
                            let w = frame.width as usize;
                            let h = frame.height as usize;
                            let y_len = w * h;
                            let uv_len = (w / 2) * (h / 2);
                            if frame.payload.len() >= y_len + uv_len * 2 {
                                let i420 = CameraFrameI420 {
                                    width: frame.width,
                                    height: frame.height,
                                    pts_us: frame.pts_us,
                                    y_plane: frame.payload[..y_len].to_vec(),
                                    u_plane: frame.payload[y_len..y_len + uv_len].to_vec(),
                                    v_plane: frame.payload[y_len + uv_len..y_len + uv_len * 2]
                                        .to_vec(),
                                };
                                let _ = input_vcam.push_frame_i420(&i420);
                            }
                        } else if frame.codec_tag == CAMERA_WIRE_CODEC_H264 {
                            let _ = input_vcam.push_encoded_packet(
                                VideoCodec::H264,
                                &frame.payload,
                                frame.pts_us,
                            );
                        }
                    }
                }
                _ => {}
            }
        }
    });

    // Spawn gamepad haptics downlink feedback loop (polls uinput/uhid/ViGEm rumble -> UDP HapticsDown)
    let haptics_gamepad = shared.gamepad.clone();
    let haptics_cipher = cipher.clone();
    let haptics_peer = peer_udp_addr.clone();
    let haptics_sock = shared.current_udp_sock();
    let haptics_task = tokio::spawn(async move {
        if !haptics_gamepad.is_supported() {
            return;
        }
        let mut seq: u16 = 0;
        let mut tick = tokio::time::interval(Duration::from_millis(8));
        loop {
            tick.tick().await;
            let events = haptics_gamepad.poll_haptics();
            if events.is_empty() {
                continue;
            }
            let Some(peer) = *haptics_peer.read().unwrap() else {
                continue;
            };
            for ev in events {
                seq = seq.wrapping_add(1);
                let inner = encode_haptics_datagram(seq, &ev);
                let sealed = {
                    let mut c = haptics_cipher.lock().unwrap();
                    c.seal_packet(UdpPacketType::EncryptedData, 0, &inner)
                };
                if let Ok((_, wire)) = sealed {
                    let _ = haptics_sock.send_to(&wire, peer).await;
                }
            }
        }
    });

    // Bidirectional anti-loop lazy-fetch clipboard coordinator
    let clip_engine = Arc::new(Mutex::new(ClipboardSyncEngine::new()));
    let pending_clip_fetches: PendingClipFetches = Arc::new(Mutex::new(HashMap::new()));
    let clip_lazy_fetcher: Arc<dyn ClipboardLazyFetcher> = Arc::new(SessionClipboardLazyFetcher {
        tcp_tx: tcp_tx.clone(),
        pending: pending_clip_fetches.clone(),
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
        Some(tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(local_offer) => {
                        if !enabled_flag.load(std::sync::atomic::Ordering::Acquire) {
                            continue;
                        }
                        let client_dir = dir_flag.load(std::sync::atomic::Ordering::Acquire);
                        let host_dir = host_admin_ref
                            .settings
                            .read()
                            .unwrap()
                            .clipboard_direction
                            .clone();
                        // Block Host->Client broadcast if either side restricts direction to ClientToHost only
                        if client_dir == 1 || host_dir == "client_to_host" {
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

    // Active video, downlink audio, virtual displays, speaker mute guard, hooks & file transfers
    let mut active_media: Option<(MediaThreadHandle, tokio::task::JoinHandle<()>)> = None;
    let mut active_video_cfg: Option<StreamVideoConfig> = None;
    let mut active_override_factory: Option<Arc<dyn VideoPipelineFactory>> = None;
    let mut active_virtual_display_ids: Vec<u32> = Vec::new();
    let mut active_audio: Option<(Box<dyn AudioStreamHandle>, tokio::task::JoinHandle<()>)> = None;
    let mut active_vmic: Option<Box<dyn AudioStreamHandle>> = None;
    let mut attached_gamepad_slots: Vec<u8> = Vec::new();
    let mut speaker_mute_guard: Option<HostSpeakerMuteGuard> = None;
    let mut active_hook_ctx: Option<(HookContext, Option<String>, Option<String>)> = None;
    let mut incoming_files: HashMap<u64, IncomingFileReceiver> = HashMap::new();
    type HostFileOfferMap =
        Arc<Mutex<HashMap<u64, (PathBuf, tokio::sync::oneshot::Sender<(bool, u32)>)>>>;
    let pending_host_file_offers: HostFileOfferMap = Arc::new(Mutex::new(HashMap::new()));
    let next_host_transfer_id = Arc::new(AtomicU64::new(100_000));
    let mut disconnect_reason = "client_disconnected".to_owned();

    // TCP Control, Clipboard, VirtualDisplay & FileTransfer loop
    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                disconnect_reason = "host_shutdown".to_owned();
                break;
            }
            _ = kick_rx.changed() => {
                if *kick_rx.borrow() {
                    info!(session_id = format_args!("0x{session_id:016x}"), "Client session disconnected by Host Admin/Tray");
                    disconnect_reason = "kicked_by_admin".to_owned();
                    break;
                }
            }
            Some(file_path) = file_send_rx.recv() => {
                // Host -> Client bidirectional rate-limited file push (triggered via `/admin/api/files/send`)
                let hset = shared.admin_state.settings.read().unwrap().clone();
                if hset.file_transfer_enabled
                    && let Ok(meta) = std::fs::metadata(&file_path)
                    && let Ok(digest) = sha256_file(&file_path)
                {
                    let tid = next_host_transfer_id.fetch_add(1, Ordering::Relaxed);
                    let fname = file_path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("file.bin")
                        .to_owned();
                    let total_bytes = meta.len();
                    let (accept_tx, accept_rx) = tokio::sync::oneshot::channel::<(bool, u32)>();
                    pending_host_file_offers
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
                                },
                            )),
                        };
                        {
                            let mut w = tcp_tx.lock().await;
                            let _ = write_tcp_mux_frame(
                                &mut *w,
                                &TcpMuxFrame::new(
                                    ChannelId::FileTransfer,
                                    Bytes::from(offer.encode_to_vec()),
                                ),
                            )
                            .await;
                        }

                        // Spawn paced 24KB chunk sender once client accepts
                        let tx_clone = tcp_tx.clone();
                        let pending_clone = pending_host_file_offers.clone();
                        let host_rate_mbps = hset.file_rate_limit_mbps.clamp(5, 100);
                        let audit_clone = shared.admin_state.audit_log.clone();
                        let cname = client_display_name.clone();
                        let cid_str = client_node_id.to_string();
                        let paddr = peer_addr.to_string();
                        let llabel = link_label.to_owned();
                        tokio::spawn(async move {
                            let Ok(Ok((accepted, client_rate))) =
                                tokio::time::timeout(Duration::from_secs(15), accept_rx).await
                            else {
                                pending_clone.lock().unwrap().remove(&tid);
                                return;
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
                                return;
                            };
                            let mut offset = 0u64;
                            let mut buf = vec![0u8; FILE_TRANSFER_CHUNK_BYTES];
                            loop {
                                let n = match tokio::io::AsyncReadExt::read(&mut f, &mut buf).await {
                                    Ok(0) => break,
                                    Ok(n) => n,
                                    Err(_) => break,
                                };
                                let wait = pacer.reserve(n, Instant::now());
                                if !wait.is_zero() {
                                    tokio::time::sleep(wait).await;
                                }
                                let is_last = offset + (n as u64) >= total_bytes;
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
                                    if write_tcp_mux_frame(
                                        &mut *w,
                                        &TcpMuxFrame::new(
                                            ChannelId::FileTransfer,
                                            Bytes::from(env.encode_to_vec()),
                                        ),
                                    )
                                    .await
                                    .is_err()
                                    {
                                        break;
                                    }
                                }
                                offset += n as u64;
                                if is_last {
                                    break;
                                }
                            }
                            audit_clone.record(
                                "file_transfer",
                                cname,
                                cid_str,
                                paddr,
                                llabel,
                                format!("host->client sent {fname} ({total_bytes}B @ {eff_rate}MB/s)"),
                            );
                        });
                }
            }
            frame_res = read_tcp_mux_frame(&mut tcp_rx) => {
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
                        stop_active_media(&mut active_media);
                        stop_active_audio(&mut active_audio);
                        stop_active_vmic(&mut active_vmic, &vmic_pcm_tx);
                        let hset = shared.admin_state.settings.read().unwrap().clone();
                        let clip_ok = req.enable_clipboard_sync && hset.clipboard_enabled;
                        clipboard_sync_enabled.store(clip_ok, Ordering::Release);
                        clipboard_dir_mode.store(req.clipboard_direction as u8, Ordering::Release);
                        abr_enabled.store(req.abr_enabled, Ordering::Release);

                        // Engage host speaker mute guard if requested by client OR host policy (Guardrail #4)
                        if (req.mute_host_speakers || hset.mute_host_on_connect)
                            && speaker_mute_guard.is_none()
                        {
                            speaker_mute_guard = Some(HostSpeakerMuteGuard::engage());
                        }

                        // Apply Sunshine-style Prep Command / App launch hooks with strict 15s timeout
                        let profile = active_profile_state.read().unwrap().clone();
                        let video_cfg = video_cfg_from_proto(req.video.as_ref(), &profile);
                        let app_id = if req.app_id.trim().is_empty() {
                            "desktop".to_owned()
                        } else {
                            req.app_id.clone()
                        };
                        let hook_ctx = HookContext {
                            client_name: client_display_name.clone(),
                            app_id: app_id.clone(),
                            width: video_cfg.width,
                            height: video_cfg.height,
                            fps: video_cfg.fps,
                        };
                        let matched_app = hset.apps.iter().find(|a| a.id == app_id).cloned();
                        if let Some(ref gprep) = hset.global_prep_cmd {
                            let res = run_lifecycle_hook("global_prep", gprep, None, &hook_ctx).await;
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
                                let _ = run_lifecycle_hook(
                                    "app_launch",
                                    launch,
                                    app.working_dir.as_deref(),
                                    &hook_ctx,
                                )
                                .await;
                            }
                        }
                        active_hook_ctx = Some((
                            hook_ctx,
                            matched_app.and_then(|a| a.undo_cmd),
                            hset.global_undo_cmd.clone(),
                        ));

                        // Privacy black-screen mode: switch to virtual display if enabled and supported
                        if hset.privacy_black_screen
                            && active_override_factory.is_none()
                            && shared.virtual_display.is_supported()
                            && let Ok(created) =
                                shared.virtual_display.create_virtual_display(VirtualDisplaySpec {
                                    width: video_cfg.width,
                                    height: video_cfg.height,
                                    refresh_mhz: video_cfg.fps.saturating_mul(1000),
                                    hdr: video_cfg.color_space == ColorSpace::Bt2020Hdr10,
                                })
                        {
                            active_virtual_display_ids.push(created.display.display_id);
                            active_override_factory = created.override_video_factory;
                        }

                        // Optional camera uplink activation
                        if req.enable_camera_uplink && hset.virtual_camera_enabled {
                            let _ = shared.virtual_camera.start(1280, 720, 30);
                        }

                        let factory = active_override_factory
                            .clone()
                            .unwrap_or_else(|| shared.video_factory.clone());
                        active_video_cfg = Some(video_cfg.clone());
                        match spawn_video_media_thread(factory, video_cfg) {
                            Ok((media_handle, pkt_rx)) => {
                                let pacer = spawn_udp_video_pacer(
                                    pkt_rx,
                                    shared.current_udp_sock(),
                                    peer_udp_addr.clone(),
                                    cipher.clone(),
                                    active_profile_state.clone(),
                                    abr_state.clone(),
                                    shared.webrtc.clone(),
                                    tcp_tx.clone(),
                                );
                                active_media = Some((media_handle, pacer));
                                shared.webrtc.set_native_stream_active(true);
                            }
                            Err(e) => {
                                warn!(error = %e, "failed to start dedicated video media thread");
                            }
                        }
                        if shared.audio_enabled {
                            let audio_cfg = audio_cfg_from_proto(req.audio.as_ref(), &profile);
                            active_audio = spawn_audio_downlink(
                                shared.audio.clone(),
                                audio_cfg,
                                shared.current_udp_sock(),
                                peer_udp_addr.clone(),
                                cipher.clone(),
                                shared.webrtc.clone(),
                            );
                            if req.enable_voice_uplink && hset.virtual_mic_enabled {
                                let (tx, rx) = crossbeam_channel::bounded::<AudioPcmFrame>(24);
                                match shared
                                    .audio
                                    .start_virtual_mic(VirtualMicConfig::default(), rx)
                                {
                                    Ok(handle) => {
                                        *vmic_pcm_tx.lock().unwrap() = Some(tx);
                                        active_vmic = Some(handle);
                                        info!("Full-duplex virtual microphone uplink active");
                                    }
                                    Err(e) => {
                                        warn!(error = %e, "Virtual microphone unavailable; voice uplink disabled");
                                    }
                                }
                            }
                        }
                    }
                    Some(control_envelope::Payload::StopStream(stop_req)) => {
                        if !stop_req.reason.is_empty() {
                            disconnect_reason = stop_req.reason;
                        }
                        stop_active_media(&mut active_media);
                        stop_active_audio(&mut active_audio);
                        stop_active_vmic(&mut active_vmic, &vmic_pcm_tx);
                        shared.virtual_camera.stop();
                        if let Some(guard) = speaker_mute_guard.take() {
                            guard.restore();
                        }
                    }
                    Some(control_envelope::Payload::ReconfigureStream(req)) => {
                        abr_enabled.store(req.abr_enabled, Ordering::Release);
                        clipboard_dir_mode.store(req.clipboard_direction as u8, Ordering::Release);
                        let profile = active_profile_state.read().unwrap().clone();
                        let video_cfg = video_cfg_from_proto(req.video.as_ref(), &profile);
                        let only_bitrate_changed = active_video_cfg.as_ref().is_some_and(|prev| {
                            prev.display_id == video_cfg.display_id
                                && prev.width == video_cfg.width
                                && prev.height == video_cfg.height
                                && prev.fps == video_cfg.fps
                                && prev.codec == video_cfg.codec
                                && prev.chroma == video_cfg.chroma
                                && prev.color_space == video_cfg.color_space
                        });
                        active_video_cfg = Some(video_cfg.clone());
                        if let Some((media_handle, _)) = &active_media {
                            if only_bitrate_changed {
                                media_handle.set_target_bitrate_kbps(video_cfg.target_bitrate_kbps);
                                media_handle.request_idr();
                            } else {
                                media_handle.reconfigure(video_cfg);
                            }
                        } else {
                            let factory = active_override_factory
                                .clone()
                                .unwrap_or_else(|| shared.video_factory.clone());
                            if let Ok((media_handle, pkt_rx)) =
                                spawn_video_media_thread(factory, video_cfg)
                            {
                                media_handle.request_idr();
                                let pacer = spawn_udp_video_pacer(
                                    pkt_rx,
                                    shared.current_udp_sock(),
                                    peer_udp_addr.clone(),
                                    cipher.clone(),
                                    active_profile_state.clone(),
                                    abr_state.clone(),
                                    shared.webrtc.clone(),
                                    tcp_tx.clone(),
                                );
                                active_media = Some((media_handle, pacer));
                            }
                        }
                        if shared.audio_enabled && req.audio.is_some() {
                            stop_active_audio(&mut active_audio);
                            let audio_cfg = audio_cfg_from_proto(req.audio.as_ref(), &profile);
                            active_audio = spawn_audio_downlink(
                                shared.audio.clone(),
                                audio_cfg,
                                shared.current_udp_sock(),
                                peer_udp_addr.clone(),
                                cipher.clone(),
                                shared.webrtc.clone(),
                            );
                        }
                    }
                    Some(control_envelope::Payload::SwitchDisplay(sw)) => {
                        info!(display_id = sw.display_id, "In-stream hot monitor switch requested");
                        let _ = shared.video_factory.select_display(sw.display_id);
                        stop_active_media(&mut active_media);
                        if let Some(mut vcfg) = active_video_cfg.clone() {
                            vcfg.display_id = sw.display_id;
                            active_video_cfg = Some(vcfg.clone());
                            let factory = active_override_factory
                                .clone()
                                .unwrap_or_else(|| shared.video_factory.clone());
                            if let Ok((media_handle, pkt_rx)) =
                                spawn_video_media_thread(factory, vcfg)
                            {
                                media_handle.request_idr();
                                let pacer = spawn_udp_video_pacer(
                                    pkt_rx,
                                    shared.current_udp_sock(),
                                    peer_udp_addr.clone(),
                                    cipher.clone(),
                                    active_profile_state.clone(),
                                    abr_state.clone(),
                                    shared.webrtc.clone(),
                                    tcp_tx.clone(),
                                );
                                active_media = Some((media_handle, pacer));
                            }
                        }
                    }
                    Some(control_envelope::Payload::HostAudioMute(req)) => {
                        if req.muted {
                            if let Some(g) = speaker_mute_guard.as_mut() {
                                g.set_muted_live(true);
                            } else {
                                speaker_mute_guard = Some(HostSpeakerMuteGuard::engage());
                            }
                        } else if let Some(g) = speaker_mute_guard.as_mut() {
                            g.set_muted_live(false);
                        }
                    }
                    Some(control_envelope::Payload::CameraUplinkConfig(cam)) => {
                        let allowed = shared.admin_state.settings.read().unwrap().virtual_camera_enabled;
                        if cam.enabled && allowed {
                            let w = cam.width.clamp(320, 1920);
                            let h = cam.height.clamp(240, 1080);
                            let fps = cam.fps.clamp(10, 60);
                            if let Err(e) = shared.virtual_camera.start(w, h, fps) {
                                warn!(error = %e, "Failed to start Host virtual camera");
                            }
                        } else {
                            shared.virtual_camera.stop();
                        }
                    }
                    Some(control_envelope::Payload::SpecialKey(sk)) => {
                        if shared.admin_state.settings.read().unwrap().allow_keyboard_mouse {
                            inject_special_key(&*shared.input, SpecialKeyAction::try_from(sk.key).unwrap_or(SpecialKeyAction::Unspecified));
                        }
                    }
                    Some(control_envelope::Payload::RemotePower(pwr)) => {
                        let action = RemotePowerAction::try_from(pwr.action)
                            .unwrap_or(RemotePowerAction::Unspecified);
                        let (accepted, message) = execute_remote_power_action(action, pwr.dry_run);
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
                                proto::RemotePowerResult { accepted, message },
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
                    Some(control_envelope::Payload::FileOffer(offer)) => {
                        let hset = shared.admin_state.settings.read().unwrap().clone();
                        let max_bytes = u64::from(hset.file_max_mb.clamp(1, 16_384)) * 1024 * 1024;
                        let mut sha = [0u8; 32];
                        let sha_ok = offer.sha256.len() == 32;
                        if sha_ok {
                            sha.copy_from_slice(&offer.sha256);
                        }
                        let (accepted, reason) = if !hset.file_transfer_enabled {
                            (false, "file transfer disabled by host".to_owned())
                        } else if !sha_ok {
                            (false, "invalid sha256 digest length".to_owned())
                        } else {
                            match IncomingFileReceiver::create(
                                offer.transfer_id,
                                std::path::Path::new(&hset.file_save_dir),
                                &offer.filename,
                                offer.total_bytes,
                                sha,
                                max_bytes,
                            ) {
                                Ok(recv) => {
                                    incoming_files.insert(offer.transfer_id, recv);
                                    (true, "accepted".to_owned())
                                }
                                Err(err) => (false, err),
                            }
                        };
                        let ack = ControlEnvelope {
                            payload: Some(control_envelope::Payload::FileAccept(
                                proto::FileTransferAccept {
                                    transfer_id: offer.transfer_id,
                                    accepted,
                                    reason,
                                    rate_limit_mbps: hset.file_rate_limit_mbps.clamp(5, 100),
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
                            let _ = tx.send((acc.accepted, acc.rate_limit_mbps));
                        }
                    }
                    Some(control_envelope::Payload::FileChunk(chunk)) => {
                        let mut done_result: Option<(bool, String, String)> = None;
                        if let Some(recv) = incoming_files.get_mut(&chunk.transfer_id) {
                            if let Err(err) = recv.write_chunk(chunk.offset, &chunk.data) {
                                incoming_files.remove(&chunk.transfer_id);
                                done_result = Some((false, String::new(), err));
                            } else if chunk.is_last
                                && let Some(fin) = incoming_files.remove(&chunk.transfer_id)
                            {
                                let expected_b = fin.expected_bytes();
                                match fin.finish() {
                                    Ok(saved) => {
                                        let saved_str = saved.to_string_lossy().into_owned();
                                        shared.admin_state.audit_log.record(
                                            "file_transfer",
                                            &client_display_name,
                                            client_node_id.to_string(),
                                            peer_addr.to_string(),
                                            link_label,
                                            format!("client->host saved {saved_str} ({expected_b}B SHA-256 verified)"),
                                        );
                                        done_result = Some((true, saved_str, String::new()));
                                    }
                                    Err(err) => {
                                        done_result = Some((false, String::new(), err));
                                    }
                                }
                            }
                        }
                        if let Some((verified, saved_path, error)) = done_result {
                            let comp = ControlEnvelope {
                                payload: Some(control_envelope::Payload::FileComplete(
                                    proto::FileTransferComplete {
                                        transfer_id: chunk.transfer_id,
                                        verified,
                                        saved_path,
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
                    Some(control_envelope::Payload::FileCancel(cancel)) => {
                        incoming_files.remove(&cancel.transfer_id);
                        pending_host_file_offers
                            .lock()
                            .unwrap()
                            .remove(&cancel.transfer_id);
                    }
                    Some(control_envelope::Payload::GamepadLifecycle(gp)) => {
                        let slot = gp.slot as u8;
                        if gp.attached {
                            let kind = match proto::GamepadKindProto::try_from(gp.kind) {
                                Ok(proto::GamepadKindProto::GamepadKindDualsense) => {
                                    GamepadKind::DualSense
                                }
                                Ok(proto::GamepadKindProto::GamepadKindSwitchPro) => {
                                    GamepadKind::SwitchPro
                                }
                                _ => GamepadKind::Xbox360,
                            };
                            match shared.gamepad.attach(slot, kind) {
                                Ok(()) => {
                                    if !attached_gamepad_slots.contains(&slot) {
                                        attached_gamepad_slots.push(slot);
                                    }
                                    info!(slot, ?kind, "Virtual gamepad attached");
                                }
                                Err(e) => {
                                    warn!(slot, ?kind, error = %e, "Failed to attach virtual gamepad");
                                }
                            }
                        } else {
                            let _ = shared.gamepad.detach(slot);
                            attached_gamepad_slots.retain(|&s| s != slot);
                            if (slot as usize) < 4 {
                                gamepad_states.lock().unwrap()[slot as usize] =
                                    GamepadState::default();
                            }
                            info!(slot, "Virtual gamepad detached");
                        }
                    }
                    Some(control_envelope::Payload::RequestIdr(req)) => {
                        debug!(reason = %req.reason, "PLI/IDR requested by client");
                        if let Some((media, _)) = &active_media {
                            media.request_idr();
                        }
                    }
                    Some(control_envelope::Payload::Telemetry(tel)) => {
                        let decision = abr_state.lock().unwrap().on_telemetry(NetworkTelemetry {
                            rtt_us: tel.rtt_us,
                            jitter_us: tel.jitter_us,
                            packet_loss_permille: tel.packet_loss_permille as u16,
                            unrecovered_frames: 0,
                        });
                        if let Some((media, _)) = &active_media {
                            if abr_enabled.load(Ordering::Acquire) {
                                media.set_target_bitrate_kbps(decision.target_bitrate_kbps);
                            }
                            if decision.request_idr {
                                media.request_idr();
                            }
                        }
                    }
                    Some(control_envelope::Payload::AsrTextInject(asr)) => {
                        if asr.commit_final
                            && !asr.utf8_text.is_empty()
                            && let Err(e) = shared.input.inject_utf8_text(&asr.utf8_text)
                        {
                            warn!(error = %e, "ASR UTF-8 text injection failed");
                        }
                    }
                    Some(control_envelope::Payload::ClipboardOffer(offer_proto)) => {
                        let hset = shared.admin_state.settings.read().unwrap().clone();
                        let dir_allows_c2h = clipboard_dir_mode.load(Ordering::Acquire) != 2
                            && hset.clipboard_direction != "host_to_client"
                            && hset.clipboard_enabled;
                        if dir_allows_c2h
                            && clipboard_sync_enabled.load(Ordering::Acquire)
                            && let Some(meta) = clipboard_offer_from_proto(offer_proto)
                        {
                            let accepted = clip_engine
                                .lock()
                                .unwrap()
                                .on_remote_offer(Instant::now(), meta.clone());
                            if accepted && let Some(cb) = shared.clipboard.clone() {
                                let fetcher = clip_lazy_fetcher.clone();
                                tokio::spawn(async move {
                                    if let Err(e) = cb.advertise_remote_offer(meta, fetcher).await {
                                        warn!(error = %e, "failed to advertise remote clipboard offer");
                                    }
                                });
                            }
                        }
                    }
                    Some(control_envelope::Payload::ClipboardFetchRequest(req)) => {
                        if let Some(cb) = shared.clipboard.clone() {
                            let tx = tcp_tx.clone();
                            let (max_chunk, max_bps) = {
                                let eng = clip_engine.lock().unwrap();
                                (eng.max_chunk_bytes(), eng.max_transfer_bytes_per_sec())
                            };
                            tokio::spawn(async move {
                                match cb.read_local_mime(&req.mime_type).await {
                                    Ok(bytes) => {
                                        let max_allowed = if req.max_bytes > 0 {
                                            req.max_bytes as usize
                                        } else {
                                            32 * 1024 * 1024
                                        };
                                        if bytes.len() > max_allowed {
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
                                                tokio::time::sleep(pace).await;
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
                                if let Some(tx) = pending_clip_fetches
                                    .lock()
                                    .unwrap()
                                    .remove(&chunk.offer_id)
                                {
                                    let _ = tx.send(Ok(complete));
                                }
                            }
                            Ok(None) => {}
                            Err(err) => {
                                if let Some(tx) = pending_clip_fetches
                                    .lock()
                                    .unwrap()
                                    .remove(&chunk.offer_id)
                                {
                                    let _ = tx.send(Err(HostError::Clipboard(err)));
                                }
                            }
                        }
                    }
                    Some(control_envelope::Payload::ClipboardFetchCancel(cancel)) => {
                        if let Some(tx) = pending_clip_fetches
                            .lock()
                            .unwrap()
                            .remove(&cancel.offer_id)
                        {
                            let _ = tx.send(Err(HostError::Clipboard(cancel.reason)));
                        }
                    }
                    Some(control_envelope::Payload::VirtualDisplay(vd_cmd)) => {
                        match vd_cmd.command {
                            Some(proto::virtual_display_command::Command::Create(create_req)) => {
                                let spec = VirtualDisplaySpec {
                                    width: create_req.width.clamp(640, 7680),
                                    height: create_req.height.clamp(360, 4320),
                                    refresh_mhz: create_req.refresh_mhz.clamp(30_000, 240_000),
                                    hdr: create_req.hdr,
                                };
                                match shared.virtual_display.create_virtual_display(spec) {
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

                                        // Hot-restart VideoPipeline at the new virtual display dimensions & immediately emit IDR
                                        stop_active_media(&mut active_media);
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
                                        match spawn_video_media_thread(factory, vcfg) {
                                            Ok((media_handle, pkt_rx)) => {
                                                media_handle.request_idr();
                                                let pacer = spawn_udp_video_pacer(
                                                    pkt_rx,
                                                    shared.current_udp_sock(),
                                                    peer_udp_addr.clone(),
                                                    cipher.clone(),
                                                    active_profile_state.clone(),
                                                    abr_state.clone(),
                                                    shared.webrtc.clone(),
                                                    tcp_tx.clone(),
                                                );
                                                active_media = Some((media_handle, pacer));
                                            }
                                            Err(e) => {
                                                warn!(error = %e, "failed to hot-restart VideoPipeline onto virtual display");
                                            }
                                        }
                                    }
                                    Err(e) => {
                                        warn!(error = %e, "create_virtual_display failed");
                                    }
                                }
                            }
                            Some(proto::virtual_display_command::Command::Destroy(destroy_req)) => {
                                let _ = shared
                                    .virtual_display
                                    .destroy_virtual_display(destroy_req.display_id);
                                active_virtual_display_ids
                                    .retain(|&id| id != destroy_req.display_id);
                                active_override_factory = None;

                                // Hot-restart VideoPipeline back onto physical display 0 with immediate IDR
                                stop_active_media(&mut active_media);
                                if let Some(mut vcfg) = active_video_cfg.clone() {
                                    vcfg.display_id = 0;
                                    if let Ok(displays) = shared.video_factory.probe_displays()
                                        && let Some(primary) = displays.first()
                                    {
                                        vcfg.width = primary.width;
                                        vcfg.height = primary.height;
                                    }
                                    active_video_cfg = Some(vcfg.clone());
                                    if let Ok((media_handle, pkt_rx)) =
                                        spawn_video_media_thread(shared.video_factory.clone(), vcfg)
                                    {
                                        media_handle.request_idr();
                                        let pacer = spawn_udp_video_pacer(
                                            pkt_rx,
                                            shared.current_udp_sock(),
                                            peer_udp_addr.clone(),
                                            cipher.clone(),
                                            active_profile_state.clone(),
                                            abr_state.clone(),
                                            shared.webrtc.clone(),
                                            tcp_tx.clone(),
                                        );
                                        active_media = Some((media_handle, pacer));
                                    }
                                }
                            }
                            None => {}
                        }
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

    stop_active_media(&mut active_media);
    shared.webrtc.set_native_stream_active(false);
    stop_active_audio(&mut active_audio);
    stop_active_vmic(&mut active_vmic, &vmic_pcm_tx);
    shared.virtual_camera.stop();
    if let Some(guard) = speaker_mute_guard.take() {
        guard.restore();
    }
    if let Some((hook_ctx, app_undo, global_undo)) = active_hook_ctx.take() {
        if let Some(ref u) = app_undo {
            let res = run_lifecycle_hook("app_undo", u, None, &hook_ctx).await;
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
    if shared
        .admin_state
        .settings
        .read()
        .unwrap()
        .lock_on_disconnect
        && let Err(e) = lock_host_session()
    {
        warn!(error = %e, "lock_on_disconnect failed");
    }
    shared.admin_state.audit_log.record(
        "disconnected",
        &client_display_name,
        client_node_id.to_string(),
        peer_addr.to_string(),
        link_label,
        disconnect_reason,
    );
    for slot in attached_gamepad_slots {
        let _ = shared.gamepad.detach(slot);
    }
    for vd_id in active_virtual_display_ids {
        let _ = shared.virtual_display.destroy_virtual_display(vd_id);
    }
    shared
        .admin_state
        .active_sessions
        .write()
        .unwrap()
        .remove(&session_id);
    shared.sessions.write().unwrap().remove(&session_id);
    input_task.abort();
    haptics_task.abort();
    if let Some(t) = clipboard_watch_task {
        t.abort();
    }
    Ok(())
}

type PendingClipFetches =
    Arc<Mutex<HashMap<u64, tokio::sync::oneshot::Sender<Result<Bytes, HostError>>>>>;

struct SessionClipboardLazyFetcher {
    tcp_tx: Arc<AsyncMutex<tokio::io::WriteHalf<tokio_rustls::server::TlsStream<TcpStream>>>>,
    pending: PendingClipFetches,
}

#[async_trait]
impl ClipboardLazyFetcher for SessionClipboardLazyFetcher {
    async fn fetch_mime(&self, offer_id: u64, mime_type: &str) -> Result<Bytes, HostError> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.pending.lock().unwrap().insert(offer_id, tx);

        let env = ControlEnvelope {
            payload: Some(control_envelope::Payload::ClipboardFetchRequest(
                proto::ClipboardFetchRequest {
                    offer_id,
                    mime_type: mime_type.to_owned(),
                    max_bytes: 32 * 1024 * 1024,
                },
            )),
        };
        {
            let mut w = self.tcp_tx.lock().await;
            write_tcp_mux_frame(
                &mut *w,
                &TcpMuxFrame::new(ChannelId::Clipboard, Bytes::from(env.encode_to_vec())),
            )
            .await?;
        }

        match tokio::time::timeout(Duration::from_secs(10), rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err(HostError::Clipboard(
                "clipboard fetch channel closed".into(),
            )),
            Err(_) => {
                self.pending.lock().unwrap().remove(&offer_id);
                Err(HostError::Clipboard(
                    "lazy clipboard fetch timed out (10s)".into(),
                ))
            }
        }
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

fn stop_active_vmic(
    active: &mut Option<Box<dyn AudioStreamHandle>>,
    tx_slot: &Arc<Mutex<Option<crossbeam_channel::Sender<AudioPcmFrame>>>>,
) {
    *tx_slot.lock().unwrap() = None;
    if let Some(handle) = active.take() {
        handle.stop();
    }
}

fn stop_active_media(active: &mut Option<(MediaThreadHandle, tokio::task::JoinHandle<()>)>) {
    if let Some((handle, pacer)) = active.take() {
        let _ = handle.stop();
        pacer.abort();
    }
}

fn stop_active_audio(
    active: &mut Option<(Box<dyn AudioStreamHandle>, tokio::task::JoinHandle<()>)>,
) {
    if let Some((handle, task)) = active.take() {
        handle.stop();
        task.abort();
    }
}

/// Start system loopback audio capture + Opus Multistream (2.0/5.1/7.1) encoding -> encrypted UDP `AudioDown`.
fn spawn_audio_downlink(
    audio_backend: Arc<dyn AudioBackend>,
    cfg: AudioCaptureConfig,
    udp_sock: Arc<UdpSocket>,
    peer_udp_addr: Arc<RwLock<Option<SocketAddr>>>,
    cipher: Arc<Mutex<UdpCipherSession>>,
    webrtc: Arc<dyn WebRtcGatewayHook>,
) -> Option<(Box<dyn AudioStreamHandle>, tokio::task::JoinHandle<()>)> {
    let (pcm_tx, pcm_rx) = crossbeam_channel::bounded::<AudioPcmFrame>(16);
    let capture_handle = match audio_backend.start_system_capture(cfg.clone(), pcm_tx) {
        Ok(h) => h,
        Err(e) => {
            warn!(error = %e, ?cfg.layout, "System audio capture unavailable; continuing video-only");
            return None;
        }
    };

    let (opus_tx, mut opus_rx) = mpsc::channel::<EncodedAudioPacket>(16);
    let layout = cfg.layout;
    let frame_ms = cfg.frame_duration_ms.clamp(5, 20);
    let bitrate_kbps = cfg.bitrate_kbps.clamp(64, 512);

    // Dedicated OS Opus encoder thread (accumulates arbitrary OS audio callback chunk sizes into exact 5ms/10ms Opus frames)
    std::thread::Builder::new()
        .name("prismlink-opus-enc".into())
        .spawn(move || {
            let Ok(mut enc) = OpusAudioEncoder::for_layout(layout, bitrate_kbps, 5) else {
                warn!(?layout, "Failed to initialize Opus multistream encoder");
                return;
            };
            let ch = usize::from(layout.channels());
            let spc = 48 * usize::from(frame_ms);
            let frame_floats = spc * ch;
            let mut accum: Vec<f32> = Vec::with_capacity(frame_floats * 2);
            let mut seq: u16 = 0;
            let mut ts_48k: u32 = 0;

            while let Ok(pcm) = pcm_rx.recv() {
                if usize::from(pcm.channels) != ch {
                    continue;
                }
                accum.extend_from_slice(&pcm.samples);
                while accum.len() >= frame_floats {
                    let frame_slice = &accum[..frame_floats];
                    let peak = frame_slice.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
                    seq = seq.wrapping_add(1);
                    let pkt = if peak < 1e-6 {
                        EncodedAudioPacket {
                            seq,
                            timestamp_48k: ts_48k,
                            dtx_silence: true,
                            opus_payload: Bytes::new(),
                        }
                    } else if let Ok(opus_payload) = enc.encode_f32(frame_slice) {
                        EncodedAudioPacket {
                            seq,
                            timestamp_48k: ts_48k,
                            dtx_silence: false,
                            opus_payload,
                        }
                    } else {
                        accum.drain(..frame_floats);
                        ts_48k = ts_48k.wrapping_add(spc as u32);
                        continue;
                    };
                    accum.drain(..frame_floats);
                    ts_48k = ts_48k.wrapping_add(spc as u32);
                    if opus_tx.blocking_send(pkt).is_err() {
                        return;
                    }
                }
            }
        })
        .ok();

    info!(
        ?layout,
        frame_ms, bitrate_kbps, "Started multi-channel Opus audio downlink"
    );

    let sender_task = tokio::spawn(async move {
        while let Some(pkt) = opus_rx.recv().await {
            if webrtc.is_enabled() && !pkt.dtx_silence {
                webrtc.publish_encoded_audio(&pkt.opus_payload, pkt.timestamp_48k);
            }
            let Some(peer) = *peer_udp_addr.read().unwrap() else {
                continue;
            };
            let inner = encode_audio_datagram(ChannelId::AudioDown, &pkt);
            let sealed = {
                let mut c = cipher.lock().unwrap();
                c.seal_packet(UdpPacketType::EncryptedData, 0, &inner)
            };
            if let Ok((_, wire)) = sealed {
                let _ = udp_sock.send_to(&wire, peer).await;
            }
        }
    });

    Some((capture_handle, sender_task))
}

/// FEC-then-Encrypt IDR micro-pacer bridging the dedicated OS media thread to the async UDP socket.
#[allow(clippy::too_many_arguments)]
fn spawn_udp_video_pacer(
    pkt_rx: crossbeam_channel::Receiver<EncodedPacket>,
    udp_sock: Arc<UdpSocket>,
    peer_udp_addr: Arc<RwLock<Option<SocketAddr>>>,
    cipher: Arc<Mutex<UdpCipherSession>>,
    profile_state: Arc<RwLock<LinkProfile>>,
    abr_state: Arc<Mutex<AbrController>>,
    webrtc: Arc<dyn WebRtcGatewayHook>,
    tcp_tx: Arc<AsyncMutex<tokio::io::WriteHalf<tokio_rustls::server::TlsStream<TcpStream>>>>,
) -> tokio::task::JoinHandle<()> {
    let (async_tx, mut async_rx) = mpsc::channel::<EncodedPacket>(4);

    // Lightweight OS bridge draining crossbeam_channel into tokio mpsc without blocking tokio worker threads.
    std::thread::Builder::new()
        .name("prismlink-pkt-bridge".into())
        .spawn(move || {
            while let Ok(pkt) = pkt_rx.recv() {
                if async_tx.blocking_send(pkt).is_err() {
                    break;
                }
            }
        })
        .ok();

    tokio::spawn(async move {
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
        while let Some(pkt) = async_rx.recv().await {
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

            // Emit real Host capture/convert/encode telemetry to client every ~250ms (non-blocking)
            let tel_elapsed = tel_last_sent.elapsed();
            if tel_elapsed >= Duration::from_millis(250) && tel_frames > 0 {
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
                };
                let env = ControlEnvelope {
                    payload: Some(control_envelope::Payload::Telemetry(snap)),
                };
                let tx_clone = tcp_tx.clone();
                tokio::spawn(async move {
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
            if webrtc.is_enabled() {
                webrtc.publish_encoded_video(&pkt);
            }

            let Some(peer) = *peer_udp_addr.read().unwrap() else {
                continue;
            };

            let profile = profile_state.read().unwrap().clone();
            let fec_permille = abr_state.lock().unwrap().current_fec_permille();

            // Strict FEC-then-Encrypt: plaintext video frame -> aligned RS-FEC shards
            let Ok(shards) = VideoFrameFecEncoder::encode_frame(
                pkt.frame_id,
                pkt.capture_ts_us,
                pkt.stream_id,
                pkt.is_idr,
                pkt.has_codec_config,
                &pkt.payload,
                &profile,
                fec_permille,
            ) else {
                continue;
            };

            let shard_count = shards.len();
            // Micro-pace large IDR bursts gently (groups of 8 shards) to prevent NIC/Wi-Fi queue overflow.
            let pace_every = if pkt.is_idr && shard_count > 32 { 8 } else { 0 };

            for (idx, shard) in shards.into_iter().enumerate() {
                let inner = shard.encode_inner_plaintext();
                let mut flags = 0u16;
                if pkt.is_idr {
                    flags |= outer_flags::IS_KEYFRAME;
                }
                if (shard.header.media_flags & video_flags::IS_PARITY) != 0 {
                    flags |= outer_flags::IS_FEC_PARITY;
                }
                if (shard.header.media_flags & video_flags::FRAME_END) != 0 {
                    flags |= outer_flags::END_OF_FRAME;
                }

                let sealed = {
                    let mut c = cipher.lock().unwrap();
                    c.seal_packet(UdpPacketType::EncryptedData, flags, &inner)
                };
                if let Ok((_, wire)) = sealed {
                    let _ = udp_sock.send_to(&wire, peer).await;
                }

                if pace_every > 0 && idx > 0 && idx % pace_every == 0 {
                    tokio::time::sleep(Duration::from_micros(120)).await;
                }
            }
        }
    })
}

fn apply_discrete_event(
    injector: &dyn InputInjector,
    gamepad: &dyn GamepadInjector,
    gp_states: &Mutex<[GamepadState; 4]>,
    event: DiscreteEventKind,
) {
    match event {
        DiscreteEventKind::Key { hid_usage, pressed } => {
            let _ = injector.key_event(hid_usage, pressed);
        }
        DiscreteEventKind::MouseButton { button, pressed } => {
            let btn = match button {
                1 => MouseButton::Left,
                2 => MouseButton::Middle,
                3 => MouseButton::Right,
                4 => MouseButton::SideBack,
                _ => MouseButton::SideForward,
            };
            let _ = injector.mouse_button(btn, pressed);
        }
        DiscreteEventKind::GamepadButtons { slot, button_mask } => {
            if (slot as usize) < 4 {
                let snap = {
                    let mut states = gp_states.lock().unwrap();
                    states[slot as usize].buttons = button_mask;
                    states[slot as usize]
                };
                let _ = gamepad.update_state(slot, &snap);
            }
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
    }
}

fn inject_special_key(input: &dyn InputInjector, action: SpecialKeyAction) {
    // USB HID Usage Page 0x07 keycodes: LCtrl=0xE0, LAlt=0xE2, LGui/Super=0xE3, Esc=0x29, F4=0x3D, Del=0x4C
    match action {
        SpecialKeyAction::CtrlAltDel => {
            let _ = input.key_event(0xE0, true);
            let _ = input.key_event(0xE2, true);
            let _ = input.key_event(0x4C, true);
            let _ = input.key_event(0x4C, false);
            let _ = input.key_event(0xE2, false);
            let _ = input.key_event(0xE0, false);
        }
        SpecialKeyAction::AltF4 => {
            let _ = input.key_event(0xE2, true);
            let _ = input.key_event(0x3D, true);
            let _ = input.key_event(0x3D, false);
            let _ = input.key_event(0xE2, false);
        }
        SpecialKeyAction::WinSuper => {
            let _ = input.key_event(0xE3, true);
            let _ = input.key_event(0xE3, false);
        }
        SpecialKeyAction::Esc => {
            let _ = input.key_event(0x29, true);
            let _ = input.key_event(0x29, false);
        }
        SpecialKeyAction::Unspecified => {}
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

fn profile_from_proto(kind: proto::LinkProfileKind, derp_region: Option<String>) -> LinkProfile {
    match kind {
        proto::LinkProfileKind::TailscaleP2p => LinkProfile::tailscale_p2p(),
        proto::LinkProfileKind::TailscaleDerp => LinkProfile::tailscale_derp(derp_region),
        _ => LinkProfile::lan_direct(),
    }
}

fn proto_from_link_kind(kind: LinkProfileKind) -> proto::LinkProfileKind {
    match kind {
        LinkProfileKind::LanDirect => proto::LinkProfileKind::LanDirect,
        LinkProfileKind::TailscaleP2p => proto::LinkProfileKind::TailscaleP2p,
        LinkProfileKind::TailscaleDerp => proto::LinkProfileKind::TailscaleDerp,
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
        width: p.width.max(320),
        height: p.height.max(240),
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
        static_frame_downclock: p.static_frame_downclock,
    }
}
