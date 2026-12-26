mod device_policy;
pub use prismlink_plugin_core::acl::default_host_data_dir;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use crossbeam_channel::{Receiver, Sender, TrySendError};
use prismlink_media_common::{
    AdaptiveVoiceAec, AudioCaptureConfig, AudioChannelLayout, AudioDspConfig, AudioJitterDecoder,
    AudioPcmFrame, CAMERA_WIRE_CODEC_H264, CAMERA_WIRE_CODEC_RAW_I420, CameraFrameI420,
    ChromaSubsampling, ClipboardFormatMeta, ClipboardOfferMeta, ClipboardSyncEngine, ColorSpace,
    EncodedAudioPacket, FILE_TRANSFER_CHUNK_BYTES, FileRatePacer, GamepadHapticsEvent, GamepadKind,
    HighFreqInputRecord, IncomingFileReceiver, LocalClipboardDecision, OpusAudioEncoder,
    ScenePreset, StreamVideoConfig, VideoCodec, decode_audio_datagram, decode_haptics_datagram,
    encode_audio_datagram, encode_camera_uplink_chunks, encode_high_freq_batch_into, sha256_file,
};
use prismlink_net::{
    CandidateEndpoint, EndpointSource, LinkWarning, PathProber, PeerTrustPolicy,
    RECOMMENDED_UDP_BUF_BYTES, RelayUdpTicket, TcpMuxReader, bind_tuned_udp_socket,
    build_tls13_client_config, decode_relay_challenge, encode_relay_response,
    export_pake_channel_binding, export_udp_session_secrets, extract_peer_ed25519_identity,
    open_client_relay_tunnel, prime_relay_udp_binding, read_tcp_mux_frame_limited,
    resolve_relay_addr, unwrap_relay_udp_packet, wrap_relay_udp_packet, write_tcp_mux_frame,
};
use prismlink_protocol::proto::{
    self, AuthStatus, Capabilities, ClientAuthClaim, ClientHello, ControlEnvelope, HostHello,
    NegotiatedSession, PakeConfirm, VideoCodecCapability, client_auth_claim, control_envelope,
};
use prismlink_protocol::{
    ChannelId, DiscreteEventKind, DiscreteInputInnerHeader, DiscreteInputSender, IdentityKeypair,
    LinkProfile, LinkProfileKind, NodeId, PROTOCOL_VERSION, PrismPakeSession,
    ReassembledVideoFrame, SessionRole, TcpMuxFrame, UdpCipherSession, UdpPacketType,
    VideoFecShard, outer_flags,
};
use prost::Message;
use rustls_pki_types::ServerName;
use tokio::net::TcpStream;
use tokio::sync::{Notify, mpsc, watch};
use tokio_rustls::TlsConnector;
use tracing::{debug, info, warn};

use crate::client_settings::{ClipboardDirection, FileReceiveMode, default_downloads_dir};
use crate::error::ClientError;
use crate::session::{MouseCoalescer, VideoReceiveEngine};
use crate::telemetry::{RttSource, TelemetryHudModel};

mod migration;
mod roaming;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
mod route;
mod transfers;
use prismlink_media_common::file_transfer::{FILE_OFFER_TIMEOUT, MAX_FOLDER_FILES};
use transfers::Download;

const MAX_CONCURRENT_INCOMING_FILES: usize = 4;
const MAX_PENDING_INCOMING_FILE_OFFERS: usize = 8;
const CLIENT_PLI_COOLDOWN: Duration = Duration::from_millis(200);
const PREAUTH_MAX_HOST_HELLO_BYTES: usize = 256 * 1024;
const CLIENT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug)]
enum P0UdpInput {
    RelativeMouse {
        dx: i16,
        dy: i16,
    },
    AbsoluteMouse {
        norm_x_u16: u16,
        norm_y_u16: u16,
        display_id: u8,
    },
    MouseScroll {
        dx: i16,
        dy: i16,
    },
    Discrete(DiscreteEventKind),
    GamepadAnalog {
        slot: u8,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
        lt: u16,
        rt: u16,
    },
    GamepadImu {
        slot: u8,
        gyro: [i16; 3],
        accel: [i16; 3],
    },
    VoiceOpusDatagram(Bytes),
}

#[derive(Debug, Clone, Copy)]
struct RxTelemetryReport {
    packet_loss_ppm: u32,
    jitter_us: u32,
    fec_recovered_packets: u32,
    unrecovered_frames: u32,
}

#[derive(Debug, Clone)]
struct PendingIncomingFileOffer {
    offered_at: Instant,
    filename: String,
    total_bytes: u64,
    expected_sha256: [u8; 32],
    relative_dir: String,
}

/// Entry returned by Host `FileBrowserResponse`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientFileBrowserEntry {
    pub name: String,
    pub rel_path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub modified_unix_secs: u64,
}

/// Operation kind echoed by Host `FileBrowserResponse`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientFileBrowserOp {
    Unspecified,
    List,
    Mkdir,
    Delete,
    Download,
}

impl From<proto::FileBrowserOp> for ClientFileBrowserOp {
    fn from(value: proto::FileBrowserOp) -> Self {
        match value {
            proto::FileBrowserOp::List => Self::List,
            proto::FileBrowserOp::Mkdir => Self::Mkdir,
            proto::FileBrowserOp::Delete => Self::Delete,
            proto::FileBrowserOp::Download => Self::Download,
            proto::FileBrowserOp::Unspecified => Self::Unspecified,
        }
    }
}

/// Async response emitted to UI when Host answers `FileBrowserRequest`.
#[derive(Debug, Clone)]
pub struct ClientFileBrowserResponse {
    pub request_id: u64,
    pub op: ClientFileBrowserOp,
    pub ok: bool,
    pub current_path: String,
    pub root_label: String,
    pub error: String,
    pub entries: Vec<ClientFileBrowserEntry>,
}

/// Authoritative Host privacy mode state synchronized via `PrivacyModeResponse`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClientPrivacyStatus {
    pub black_screen: bool,
    pub lock_physical_input: bool,
    pub supported: bool,
    pub detail: String,
}

/// Structured graceful termination reason received from Host (`SessionTerminated` or UDP `[0x03, reason]`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientDisconnectReason {
    pub code: String,
    pub detail: String,
    pub allow_reconnect: bool,
}

/// Role assigned to this client session by Host's authoritative `ControlArbiter`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ClientControlRole {
    #[default]
    Controller,
    Observer,
}

/// Live single-controller & multi-viewer status synced from Host `ControlStateUpdate`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientControlState {
    pub controller_session_id: u64,
    pub controller_name: String,
    pub your_role: ClientControlRole,
    pub connected_clients: u32,
    pub observer_count: u32,
    pub handoff_available: bool,
    pub pending_handoff_request_id: u64,
    pub pending_requester_name: String,
}

impl Default for ClientControlState {
    fn default() -> Self {
        Self {
            controller_session_id: 0,
            controller_name: String::new(),
            your_role: ClientControlRole::Controller,
            connected_clients: 1,
            observer_count: 0,
            handoff_available: false,
            pending_handoff_request_id: 0,
            pending_requester_name: String::new(),
        }
    }
}

/// Control handoff workflow events emitted by Host to active controller / observers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientControlHandoffEvent {
    IncomingRequest {
        request_id: u64,
        requester_session_id: u64,
        requester_name: String,
        reason: String,
        timeout_secs: u32,
    },
    Result {
        request_id: u64,
        approved: bool,
        new_controller_session_id: u64,
        new_controller_name: String,
        reason: String,
    },
}

/// Remote OS cursor visibility / confinement state pushed by Host for Smart Hybrid mouse mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ClientCursorCaptureState {
    pub pointer_locked_or_hidden: bool,
    pub cursor_visible: bool,
    pub cursor_confined: bool,
}

/// Real-time text chat message exchanged over `ChannelId::ControlSignaling`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientChatMessage {
    pub message_id: u64,
    pub sender_name: String,
    pub from_host: bool,
    pub text: String,
    pub timestamp_unix: u64,
}

/// Screen whiteboard / laser pointer annotation action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientAnnotationAction {
    Unspecified,
    Stroke,
    Laser,
    Undo,
    Clear,
}

/// Screen annotation event synchronized between Client and Host (normalized `[0.0, 1.0]` coordinates).
#[derive(Debug, Clone, PartialEq)]
pub struct ClientAnnotationEvent {
    pub stroke_id: u64,
    pub action: ClientAnnotationAction,
    pub display_id: u32,
    pub color_argb: u32,
    pub stroke_width: f32,
    pub points: Vec<(f32, f32)>,
    pub from_host: bool,
}

/// Progress notification emitted during `connect_to_host_with_progress`.
#[derive(Debug, Clone)]
pub enum ConnectProgressEvent {
    PendingApproval {
        host_name: String,
        detail: String,
        timeout_secs: u32,
    },
}

/// Live per-session permissions enforced & pushed by the Host (RustDesk-style live toggles).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientSessionPermissions {
    pub allow_keyboard_mouse: bool,
    pub allow_gamepad: bool,
    pub allow_clipboard: bool,
    pub allow_file_transfer: bool,
    pub allow_remote_power: bool,
    pub view_only: bool,
}

impl ClientSessionPermissions {
    pub fn can_transfer_files(&self) -> bool {
        self.allow_file_transfer && !self.view_only
    }
}

impl Default for ClientSessionPermissions {
    fn default() -> Self {
        Self {
            allow_keyboard_mouse: true,
            allow_gamepad: true,
            allow_clipboard: true,
            allow_file_transfer: true,
            allow_remote_power: true,
            view_only: false,
        }
    }
}

/// Connection options passed to `connect_to_host`.
#[derive(Debug, Clone)]
pub struct ConnectOptions {
    pub device_policy_path: Option<PathBuf>,
    pub client_name: String,
    pub candidates: Vec<CandidateEndpoint>,
    /// Optional manually pinned IP address from Host settings; when reachable, always preferred
    /// over Happy Eyeballs tier ranking (falls back cleanly to other reachable endpoints if offline).
    pub preferred_ip: Option<std::net::IpAddr>,
    pub expected_host_id: Option<NodeId>,
    pub require_pinned_host_for_password: bool,
    pub pairing_pin: Option<String>,
    pub unattended_password: Option<String>,
    pub preset: ScenePreset,
    pub preferred_codec: VideoCodec,
    pub prefer_auto_codec: bool,
    pub target_width: u32,
    pub target_height: u32,
    pub target_fps: u32,
    /// Constant frame rate (CFR): when true, Host emits frames at a steady `1/target_fps` cadence
    /// even when the desktop is static (disabling static-frame downclocking).
    pub constant_fps: bool,
    pub bitrate_kbps: Option<u32>,
    pub preferred_audio_layout: AudioChannelLayout,
    pub prefer_hdr10: bool,
    pub prefer_yuv444: bool,
    pub mute_host_speakers: bool,
    pub request_auto_unlock: bool,
    pub abr_enabled: bool,
    pub enable_camera_uplink: bool,
    pub app_id: String,
    pub quit_app_on_disconnect: bool,
    pub clipboard_enabled: bool,
    pub clipboard_direction: ClipboardDirection,
    pub clipboard_max_mb: u32,
    pub file_transfer_enabled: bool,
    pub file_receive_mode: FileReceiveMode,
    pub file_save_dir: PathBuf,
    pub file_max_mb: u32,
    pub file_rate_limit_mbps: u32,
    pub relay_server: Option<String>,
    pub relay_key: Option<String>,
    pub resume_session_id: u64,
    pub resume_token: Vec<u8>,
}

impl ConnectOptions {
    pub fn direct_lan(tcp_addr: SocketAddr, udp_port: u16, preset: ScenePreset) -> Self {
        let udp_addr = SocketAddr::new(tcp_addr.ip(), udp_port);
        Self {
            device_policy_path: None,
            client_name: "PrismLink-Desktop".into(),
            candidates: vec![CandidateEndpoint {
                source: EndpointSource::StaticManual,
                tcp_addr,
                udp_addr,
                tailscale_derp_region: None,
            }],
            preferred_ip: None,
            expected_host_id: None,
            // Strict default (H-3): never transmit unattended_password over unpinned TOFU TLS.
            require_pinned_host_for_password: true,
            pairing_pin: None,
            unattended_password: None,
            preset,
            preferred_codec: VideoCodec::Hevc,
            prefer_auto_codec: true,
            target_width: 2560,
            target_height: 1440,
            target_fps: 120,
            constant_fps: false,
            bitrate_kbps: None,
            preferred_audio_layout: AudioChannelLayout::Stereo20,
            prefer_hdr10: false,
            prefer_yuv444: preset == ScenePreset::Studio444,
            mute_host_speakers: false,
            request_auto_unlock: false,
            abr_enabled: true,
            enable_camera_uplink: false,
            app_id: "desktop".into(),
            quit_app_on_disconnect: false,
            clipboard_enabled: true,
            clipboard_direction: ClipboardDirection::Bidirectional,
            clipboard_max_mb: 32,
            file_transfer_enabled: true,
            file_receive_mode: FileReceiveMode::Prompt,
            file_save_dir: default_downloads_dir(),
            file_max_mb: 1024,
            file_rate_limit_mbps: 20,
            relay_server: None,
            relay_key: None,
            resume_session_id: 0,
            resume_token: Vec::new(),
        }
    }
}

/// Real-time progress & completion events for bidirectional `ChannelId::FileTransfer`.
#[derive(Debug, Clone)]
pub enum ClientFileTransferEvent {
    /// Emitted when Host pushes a file and `file_receive_mode == FileReceiveMode::Prompt`.
    /// UI must call `ActiveClientSession::respond_incoming_file_offer(transfer_id, accept)`.
    PendingOffer {
        transfer_id: u64,
        filename: String,
        total_bytes: u64,
    },
    Started {
        transfer_id: u64,
        direction: String,
        filename: String,
        total_bytes: u64,
    },
    Progress {
        transfer_id: u64,
        direction: String,
        filename: String,
        transferred_bytes: u64,
        total_bytes: u64,
    },
    Completed {
        transfer_id: u64,
        direction: String,
        filename: String,
        saved_path: String,
        sha256_hex: String,
    },
    Failed {
        transfer_id: u64,
        direction: String,
        filename: String,
        reason: String,
    },
}

/// Host execution feedback for `RemotePowerCommand`.
#[derive(Debug, Clone)]
pub struct ClientPowerResult {
    pub action: String,
    pub accepted: bool,
    pub detail: String,
}

/// Events emitted by the bidirectional anti-loop lazy-fetch clipboard engine to the UI/platform layer.
#[derive(Debug, Clone)]
pub enum ClientClipboardEvent {
    /// Host advertised a new lightweight clipboard offer (MIME metadata + SHA-256; zero payload yet).
    RemoteOffer(ClipboardOfferMeta),
    /// Host actually pasted and lazily requested our local clipboard bytes for `mime_type`.
    RemoteFetchRequest {
        offer_id: u64,
        mime_type: String,
        max_bytes: u64,
    },
    /// Completed lazy fetch from Host after the local user pasted.
    RemoteFetchCompleted {
        offer_id: u64,
        mime_type: String,
        data: Bytes,
    },
    /// Remote lazy fetch cancelled or errored.
    RemoteFetchCancelled { offer_id: u64, reason: String },
}

/// Optional callback invoked with every decoded downlink PCM frame (pre-wired Phase 3 AEC3 reference tap).
pub type AudioReferenceTap = Arc<dyn Fn(&AudioPcmFrame) + Send + Sync>;

/// Outbound command dispatched from UI/SDL3 thread to the active `ClientSession` async runtime.
#[derive(Debug)]
pub enum ClientCommand {
    RelativeMouse {
        dx: i16,
        dy: i16,
    },
    AbsoluteMouse {
        norm_x_u16: u16,
        norm_y_u16: u16,
        display_id: u8,
    },
    MouseScroll {
        dx: i16,
        dy: i16,
    },
    Discrete(DiscreteEventKind),
    GamepadLifecycle {
        slot: u8,
        attached: bool,
        kind: GamepadKind,
    },
    GamepadAnalog {
        slot: u8,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
        lt: u16,
        rt: u16,
    },
    GamepadImu {
        slot: u8,
        gyro: [i16; 3],
        accel: [i16; 3],
    },
    VoiceOpusDatagram(Bytes),
    AsrTextInject {
        sequence: u64,
        utf8_text: String,
        commit_final: bool,
    },
    ClipboardOffer(ClipboardOfferMeta),
    ClipboardFetchRequest {
        offer_id: u64,
        mime_type: String,
        max_bytes: u64,
    },
    ClipboardSendLazyData {
        offer_id: u64,
        mime_type: String,
        data: Bytes,
    },
    CreateVirtualDisplay {
        width: u32,
        height: u32,
        refresh_mhz: u32,
        hdr: bool,
    },
    DestroyVirtualDisplay {
        display_id: u32,
    },
    SwitchDisplay {
        display_id: u32,
    },
    OpenDisplayStream {
        stream_id: u8,
        display_id: u32,
        video: StreamVideoConfig,
    },
    CloseDisplayStream {
        stream_id: u8,
    },
    SetPrivacyMode {
        black_screen: bool,
        lock_physical_input: bool,
    },
    SetHostAudioMute {
        muted: bool,
    },
    SetCameraUplink {
        enabled: bool,
        width: u32,
        height: u32,
        fps: u32,
    },
    CameraUplinkDatagram(Bytes),
    SendSpecialKey {
        action: proto::SpecialKeyAction,
    },
    SendRemotePower {
        action: proto::RemotePowerAction,
        dry_run: bool,
    },
    SendFile {
        transfer_id: u64,
        path: PathBuf,
        relative_dir: String,
        rate_limit_mbps: u32,
    },
    SetFileTransferEnabled(bool),
    CancelFileTransfer {
        transfer_id: u64,
    },
    RespondIncomingFileOffer {
        transfer_id: u64,
        accept: bool,
    },
    FileBrowser {
        request_id: u64,
        op: proto::FileBrowserOp,
        path: String,
    },
    RequestIdr {
        stream_id: u8,
        reason: String,
    },
    Reconfigure {
        preset: ScenePreset,
        video: StreamVideoConfig,
        audio: Option<AudioCaptureConfig>,
        mute_host_speakers: Option<bool>,
        abr_enabled: Option<bool>,
    },
    OfferUdpProfile(LinkProfile),
    SendChat {
        message_id: u64,
        sender_name: String,
        text: String,
        timestamp_unix: u64,
    },
    SendAnnotation(ClientAnnotationEvent),
    RequestControlHandoff {
        reason: String,
    },
    RespondControlHandoff {
        request_id: u64,
        approve: bool,
        reason: String,
    },
    ReleaseControl {
        reason: String,
    },
    Disconnect,
}

#[derive(Clone)]
struct ClientUdpTarget {
    sock: Arc<tokio::net::UdpSocket>,
    dest: SocketAddr,
    relay_ticket: Option<RelayUdpTicket>,
}

async fn send_client_udp_datagram(target: &Arc<RwLock<ClientUdpTarget>>, wire: &[u8]) {
    let cur = target.read().unwrap().clone();
    if let Some(tid) = cur.relay_ticket {
        let wrapped = wrap_relay_udp_packet(tid, false, wire);
        let _ = cur.sock.send_to(&wrapped, cur.dest).await;
    } else {
        let _ = cur.sock.send_to(wire, cur.dest).await;
    }
}

type VideoStreamSlot = (
    VideoReceiveEngine,
    Sender<ReassembledVideoFrame>,
    Receiver<ReassembledVideoFrame>,
);
type VideoStreamRegistry = Arc<Mutex<HashMap<u8, VideoStreamSlot>>>;
type AudioRecorderTapSlot = Arc<Mutex<Option<Sender<(Bytes, u64)>>>>;

/// Live client connection handle owned by `client-desktop` (or Android UniFFI).
///
/// Strictly decoupled from `libavcodec` / GPU rendering: exposes only platform-agnostic
/// `ReassembledVideoFrame` packets, decoded multi-channel `AudioPcmFrame`s, gamepad haptics,
/// anti-loop lazy clipboard events, bidirectional file transfer events, full-duplex WebRTC
/// AEC3/NS/AGC/HPF voice uplink, camera uplink, shared `TelemetryHudModel`, and non-blocking input APIs.
pub struct ActiveClientSession {
    pub host_id: NodeId,
    pub host_name: String,
    pub host_platform: proto::PlatformOs,
    pub host_tcp_addr: SocketAddr,
    pub session_id: u64,
    /// Initial handshake snapshot. Read `active_link_profile` for live settings.
    pub link_profile: LinkProfile,
    pub active_link_profile: Arc<RwLock<LinkProfile>>,
    pub link_warning: Option<LinkWarning>,
    pub negotiated: NegotiatedSession,
    pub negotiated_codec: VideoCodec,
    pub active_video_config: Arc<RwLock<StreamVideoConfig>>,
    pub active_audio_layout: Arc<RwLock<AudioChannelLayout>>,
    pub video_rx: Receiver<ReassembledVideoFrame>,
    pub audio_rx: Receiver<AudioPcmFrame>,
    pub haptics_rx: Receiver<GamepadHapticsEvent>,
    pub clipboard_rx: Receiver<ClientClipboardEvent>,
    pub file_event_rx: Receiver<ClientFileTransferEvent>,
    pub file_browser_rx: Receiver<ClientFileBrowserResponse>,
    pub power_result_rx: Receiver<ClientPowerResult>,
    pub chat_rx: Receiver<ClientChatMessage>,
    pub annotation_rx: Receiver<ClientAnnotationEvent>,
    pub control_handoff_rx: Receiver<ClientControlHandoffEvent>,
    pub active_stream_config_rx: Receiver<StreamVideoConfig>,
    pub cursor_capture_rx: Receiver<ClientCursorCaptureState>,
    pub session_permissions: Arc<RwLock<ClientSessionPermissions>>,
    pub control_state: Arc<RwLock<ClientControlState>>,
    pub cursor_capture_state: Arc<RwLock<ClientCursorCaptureState>>,
    pub disconnect_reason: Arc<RwLock<Option<ClientDisconnectReason>>>,
    pub privacy_status: Arc<RwLock<ClientPrivacyStatus>>,
    pub active_virtual_display_id: Arc<RwLock<Option<u32>>>,
    pub telemetry: Arc<RwLock<TelemetryHudModel>>,
    client_name: String,
    resume_token: Vec<u8>,
    file_save_dir: Arc<RwLock<PathBuf>>,
    video_streams: VideoStreamRegistry,
    audio_ref_tap: Arc<RwLock<Option<AudioReferenceTap>>>,
    audio_recorder_tap: AudioRecorderTapSlot,
    voice_aec: Arc<Mutex<AdaptiveVoiceAec>>,
    voice_tx_active: Arc<AtomicBool>,
    external_aec_far_end: Arc<AtomicBool>,
    last_voice_tx_ms: Arc<AtomicU64>,
    session_epoch: Instant,
    voice_encoder: Mutex<Option<OpusAudioEncoder>>,
    voice_dtx_hangover: std::sync::atomic::AtomicU32,
    voice_seq: std::sync::atomic::AtomicU16,
    voice_ts_48k: std::sync::atomic::AtomicU32,
    asr_seq: std::sync::atomic::AtomicU64,
    next_transfer_id: AtomicU64,
    camera_frame_seq: std::sync::atomic::AtomicU32,
    camera_latest: Arc<Mutex<Option<Vec<Bytes>>>>,
    camera_notify: Arc<Notify>,
    clipboard_engine: Arc<Mutex<ClipboardSyncEngine>>,
    clipboard_enabled: bool,
    clipboard_direction: ClipboardDirection,
    clipboard_max_bytes: usize,
    audio_reconfig_tx: mpsc::UnboundedSender<(AudioChannelLayout, u16)>,
    p0_udp_tx: mpsc::Sender<P0UdpInput>,
    network_changed: Arc<Notify>,
    migration_tx: watch::Sender<Option<(SocketAddr, LinkProfile)>>,
    cmd_tx: mpsc::UnboundedSender<ClientCommand>,
    shutdown_tx: watch::Sender<bool>,
    disconnected: Arc<AtomicBool>,
    first_video_frame_received: Arc<AtomicBool>,
    udp_rx_packets: Arc<AtomicU64>,
}

impl ActiveClientSession {
    /// Returns `true` once the underlying TCP control channel has closed or failed.
    pub fn is_disconnected(&self) -> bool {
        self.disconnected.load(Ordering::Acquire)
    }

    /// Returns `true` once at least one complete video frame has been reassembled on stream 0.
    pub fn first_video_frame_received(&self) -> bool {
        self.first_video_frame_received.load(Ordering::Acquire)
    }

    /// Total authenticated UDP datagrams received from Host on this session (0 indicates UDP blocked).
    pub fn udp_rx_packets(&self) -> u64 {
        self.udp_rx_packets.load(Ordering::Acquire)
    }

    /// Wall-clock duration elapsed since the session stream started.
    pub fn elapsed_since_start(&self) -> Duration {
        self.session_epoch.elapsed()
    }

    /// Structured graceful termination reason (if Host sent `SessionTerminated` or UDP `[0x03, reason]`).
    pub fn disconnect_reason(&self) -> Option<ClientDisconnectReason> {
        self.disconnect_reason.read().unwrap().clone()
    }

    /// Snapshot of the Host's authoritative multi-client control state.
    pub fn control_state(&self) -> ClientControlState {
        self.control_state.read().unwrap().clone()
    }

    /// Request control handoff from the active controller (or immediately claim a vacant seat).
    pub fn request_control_handoff(&self, reason: impl Into<String>) {
        let _ = self.cmd_tx.send(ClientCommand::RequestControlHandoff {
            reason: reason.into(),
        });
    }

    /// Approve or deny an incoming control handoff request (active controller only).
    pub fn respond_control_handoff(
        &self,
        request_id: u64,
        approve: bool,
        reason: impl Into<String>,
    ) {
        let _ = self.cmd_tx.send(ClientCommand::RespondControlHandoff {
            request_id,
            approve,
            reason: reason.into(),
        });
    }

    /// Voluntarily release control back to vacant observer state.
    pub fn release_control(&self, reason: impl Into<String>) {
        let _ = self.cmd_tx.send(ClientCommand::ReleaseControl {
            reason: reason.into(),
        });
    }

    /// Update the local target directory used for incoming `Host -> Client` file downloads.
    pub fn set_file_save_dir(&self, dir: PathBuf) {
        *self.file_save_dir.write().unwrap() = dir;
    }

    /// Attach or detach a zero-reencode raw Opus audio packet tap for local MKV recording.
    pub fn set_audio_recorder_tap(&self, tap: Option<Sender<(Bytes, u64)>>) {
        *self.audio_recorder_tap.lock().unwrap() = tap;
    }

    /// Return `(session_id, resume_token)` for seamless 30s session resume across network changes.
    pub fn resume_credentials(&self) -> (u64, Vec<u8>) {
        (self.session_id, self.resume_token.clone())
    }

    /// Try a direct UDP path while the current TCP control session is alive.
    /// Keep using the existing path and profile until the Host validates the
    /// rebound socket and returns authenticated traffic on it.
    pub fn migrate_udp_path(&self, new_udp_addr: SocketAddr, new_profile: LinkProfile) {
        let _ = self.migration_tx.send(Some((new_udp_addr, new_profile)));
    }

    /// The OS has a new default route. Probe the current direct peer from a
    /// fresh socket, without interrupting an explicit handoff or changing tiers.
    pub fn notify_network_changed(&self) {
        self.network_changed.notify_one();
    }

    /// Send a real-time session text chat message to the Host operator and connected peers.
    pub fn send_chat_message(&self, text: impl Into<String>) -> ClientChatMessage {
        let trimmed: String = text.into().trim().chars().take(2048).collect();
        let now_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let msg_id = self.next_transfer_id.fetch_add(1, Ordering::Relaxed) + 1;
        let msg = ClientChatMessage {
            message_id: msg_id,
            sender_name: self.client_name.clone(),
            from_host: false,
            text: trimmed.clone(),
            timestamp_unix: now_unix,
        };
        if !trimmed.is_empty() {
            let _ = self.cmd_tx.send(ClientCommand::SendChat {
                message_id: msg.message_id,
                sender_name: msg.sender_name.clone(),
                text: trimmed,
                timestamp_unix: now_unix,
            });
        }
        msg
    }

    /// Send a whiteboard stroke, laser pointer dot, undo, or clear event to the Host.
    pub fn send_annotation(&self, event: ClientAnnotationEvent) {
        let _ = self.cmd_tx.send(ClientCommand::SendAnnotation(event));
    }
    pub fn send_relative_mouse(&self, dx: i16, dy: i16) {
        let _ = self
            .p0_udp_tx
            .try_send(P0UdpInput::RelativeMouse { dx, dy });
    }

    pub fn send_absolute_mouse(&self, norm_x: f32, norm_y: f32, display_id: u8) {
        let nx = (norm_x.clamp(0.0, 1.0) * 65535.0).round() as u16;
        let ny = (norm_y.clamp(0.0, 1.0) * 65535.0).round() as u16;
        let _ = self.p0_udp_tx.try_send(P0UdpInput::AbsoluteMouse {
            norm_x_u16: nx,
            norm_y_u16: ny,
            display_id,
        });
    }

    pub fn send_scroll(&self, dx: i16, dy: i16) {
        let _ = self.p0_udp_tx.try_send(P0UdpInput::MouseScroll { dx, dy });
    }

    pub fn send_discrete(&self, event: DiscreteEventKind) {
        let _ = self.p0_udp_tx.try_send(P0UdpInput::Discrete(event));
    }

    pub fn attach_gamepad(&self, slot: u8, kind: GamepadKind) {
        let _ = self.cmd_tx.send(ClientCommand::GamepadLifecycle {
            slot,
            attached: true,
            kind,
        });
    }

    pub fn detach_gamepad(&self, slot: u8) {
        let _ = self.cmd_tx.send(ClientCommand::GamepadLifecycle {
            slot,
            attached: false,
            kind: GamepadKind::Xbox360,
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub fn send_gamepad_analog(
        &self,
        slot: u8,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
        lt: u16,
        rt: u16,
    ) {
        let _ = self.p0_udp_tx.try_send(P0UdpInput::GamepadAnalog {
            slot,
            lx,
            ly,
            rx,
            ry,
            lt,
            rt,
        });
    }

    pub fn send_gamepad_imu(&self, slot: u8, gyro: [i16; 3], accel: [i16; 3]) {
        let _ = self
            .p0_udp_tx
            .try_send(P0UdpInput::GamepadImu { slot, gyro, accel });
    }

    pub fn send_gamepad_buttons(&self, slot: u8, button_mask: u32) {
        self.send_discrete(DiscreteEventKind::GamepadButtons { slot, button_mask });
    }

    /// Install an extra downlink reference tap receiving decoded speaker PCM.
    pub fn set_audio_reference_tap(&self, tap: Option<AudioReferenceTap>) {
        *self.audio_ref_tap.write().unwrap() = tap;
    }

    /// Explicitly gate AEC3 far-end reference feeding based on whether mic transmission is active.
    pub fn set_voice_tx_active(&self, active: bool) {
        let prev = self.voice_tx_active.swap(active, Ordering::AcqRel);
        if prev && !active {
            self.flush_voice_dsp();
        }
    }

    pub fn is_voice_tx_active(&self) -> bool {
        self.voice_tx_active.load(Ordering::Acquire)
    }

    /// Select whether the caller (e.g. `client-desktop` `SdlAudioPlayer`) supplies post-mute,
    /// post-volume speaker PCM directly to `feed_aec_far_end_interleaved` instead of Task 1
    /// tapping pre-mute decoded PCM.
    pub fn set_external_aec_reference(&self, external: bool) {
        self.external_aec_far_end.store(external, Ordering::Release);
    }

    /// Feed exact post-mute, post-volume rendered speaker PCM (interleaved 48 kHz) into AEC3
    /// while microphone capture is active.
    pub fn feed_aec_far_end_interleaved(&self, interleaved_48k: &[f32], channels: u16) {
        if !self.voice_tx_active.load(Ordering::Acquire) || interleaved_48k.is_empty() {
            return;
        }
        self.voice_aec
            .lock()
            .unwrap()
            .feed_far_end_interleaved(interleaved_48k, channels);
    }

    /// Flush residual partial DSP/FIFO samples when closing or muting the microphone so
    /// subsequent talkspurts never splice stale pre-mute audio.
    pub fn flush_voice_dsp(&self) {
        self.voice_aec.lock().unwrap().flush_near_fifo();
        self.voice_dtx_hangover.store(0, Ordering::Release);
    }

    pub fn aec_backend_name(&self) -> &'static str {
        self.voice_aec.lock().unwrap().backend_name()
    }

    pub fn set_aec_enabled(&self, enabled: bool) {
        self.voice_aec.lock().unwrap().set_enabled(enabled);
    }

    pub fn is_aec_enabled(&self) -> bool {
        self.voice_aec.lock().unwrap().is_enabled()
    }

    pub fn set_aec_delay_ms(&self, delay_ms: i32) {
        self.voice_aec.lock().unwrap().set_stream_delay_ms(delay_ms);
    }

    pub fn apply_audio_dsp_config(&self, cfg: AudioDspConfig) {
        self.voice_aec.lock().unwrap().apply_dsp_config(cfg);
    }

    pub fn switch_display(&self, display_id: u32) {
        let _ = self
            .cmd_tx
            .send(ClientCommand::SwitchDisplay { display_id });
    }

    /// Open a concurrent secondary display video stream (`stream_id` in `1..=3`) multiplexed over
    /// the same encrypted UDP session, returning `(stream_id, frame_rx)` for a secondary window.
    pub fn open_display_stream(
        &self,
        display_id: u32,
        mut video: StreamVideoConfig,
    ) -> Result<(u8, Receiver<ReassembledVideoFrame>), ClientError> {
        clamp_video_cfg_to_negotiated(&self.negotiated, &mut video);
        video.target_bitrate_kbps = video
            .target_bitrate_kbps
            .min(self.active_link_profile.read().unwrap().max_bitrate_kbps);
        video.display_id = display_id;
        let mut streams = self.video_streams.lock().unwrap();
        let stream_id = (1u8..=3u8)
            .find(|sid| !streams.contains_key(sid))
            .ok_or_else(|| {
                ClientError::AuthRejected(
                    "maximum concurrent secondary display streams (3) already open".into(),
                )
            })?;
        let (tx, rx) = crossbeam_channel::bounded::<ReassembledVideoFrame>(4);
        streams.insert(stream_id, (VideoReceiveEngine::new(), tx, rx.clone()));
        drop(streams);
        let _ = self.cmd_tx.send(ClientCommand::OpenDisplayStream {
            stream_id,
            display_id,
            video,
        });
        Ok((stream_id, rx))
    }

    /// Close a previously opened concurrent secondary display stream (`stream_id` in `1..=3`).
    pub fn close_display_stream(&self, stream_id: u8) {
        if stream_id >= 1 {
            self.video_streams.lock().unwrap().remove(&stream_id);
            let _ = self
                .cmd_tx
                .send(ClientCommand::CloseDisplayStream { stream_id });
        }
    }

    /// Toggle Host privacy black-screen mode (+ optional physical input lock if Host policy allows).
    pub fn set_privacy_mode(&self, black_screen: bool, lock_physical_input: bool) {
        let _ = self.cmd_tx.send(ClientCommand::SetPrivacyMode {
            black_screen,
            lock_physical_input,
        });
    }

    pub fn set_host_audio_mute(&self, muted: bool) {
        let _ = self.cmd_tx.send(ClientCommand::SetHostAudioMute { muted });
    }

    pub fn set_camera_uplink(&self, enabled: bool, width: u32, height: u32, fps: u32) {
        let _ = self.cmd_tx.send(ClientCommand::SetCameraUplink {
            enabled,
            width,
            height,
            fps,
        });
    }

    /// Fragment and enqueue a compressed H.264 camera uplink frame onto encrypted UDP `ChannelId::CameraUplink`
    /// via a latest-frame-wins 1-slot mailbox (never starves P0 input or queues stale frames).
    pub fn send_camera_h264_frame(&self, width: u32, height: u32, pts_us: u64, annexb_h264: &[u8]) {
        if annexb_h264.is_empty() {
            return;
        }
        let frame_id = self.camera_frame_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let chunks = encode_camera_uplink_chunks(
            CAMERA_WIRE_CODEC_H264,
            frame_id,
            width as u16,
            height as u16,
            pts_us,
            annexb_h264,
        );
        if !chunks.is_empty() {
            *self.camera_latest.lock().unwrap() = Some(chunks);
            self.camera_notify.notify_one();
        }
    }

    /// Fragment and enqueue a raw I420 camera frame onto encrypted UDP `ChannelId::CameraUplink`.
    pub fn send_camera_i420_frame(&self, frame: &CameraFrameI420) {
        let frame_id = self.camera_frame_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let mut raw =
            Vec::with_capacity(frame.y_plane.len() + frame.u_plane.len() + frame.v_plane.len());
        raw.extend_from_slice(&frame.y_plane);
        raw.extend_from_slice(&frame.u_plane);
        raw.extend_from_slice(&frame.v_plane);
        let chunks = encode_camera_uplink_chunks(
            CAMERA_WIRE_CODEC_RAW_I420,
            frame_id,
            frame.width as u16,
            frame.height as u16,
            frame.pts_us,
            &raw,
        );
        if !chunks.is_empty() {
            *self.camera_latest.lock().unwrap() = Some(chunks);
            self.camera_notify.notify_one();
        }
    }

    pub fn send_special_key(&self, action: proto::SpecialKeyAction) {
        let _ = self.cmd_tx.send(ClientCommand::SendSpecialKey { action });
    }

    pub fn send_remote_power(&self, action: proto::RemotePowerAction, dry_run: bool) {
        let _ = self
            .cmd_tx
            .send(ClientCommand::SendRemotePower { action, dry_run });
    }

    /// Queue a rate-limited `Client -> Host` file transfer on `ChannelId::FileTransfer` (24 KB chunks + SHA-256).
    /// Returns the allocated `transfer_id`.
    pub fn send_file(&self, path: PathBuf, rate_limit_mbps: u32) -> u64 {
        self.send_file_to_dir(path, String::new(), rate_limit_mbps)
    }

    /// Queue a rate-limited `Client -> Host` file transfer targeting an optional `relative_dir`
    /// (prefix `"@browse:<rel>"` targets the remote File Browser directory; plain `<rel>` targets `file_save_dir`).
    pub fn send_file_to_dir(
        &self,
        path: PathBuf,
        relative_dir: impl Into<String>,
        rate_limit_mbps: u32,
    ) -> u64 {
        let transfer_id = self.next_transfer_id.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self.cmd_tx.send(ClientCommand::SendFile {
            transfer_id,
            path,
            relative_dir: relative_dir.into(),
            rate_limit_mbps: rate_limit_mbps.clamp(5, 100),
        });
        transfer_id
    }

    /// Recursively enqueue all regular files inside `dir_path` (skipping symlinks, capped at 512 files)
    /// preserving subdirectory hierarchy relative to `remote_base_dir`.
    pub fn send_folder_recursive(
        &self,
        dir_path: PathBuf,
        remote_base_dir: impl Into<String>,
        rate_limit_mbps: u32,
    ) -> Result<Vec<u64>, ClientError> {
        let meta = std::fs::symlink_metadata(&dir_path).map_err(|e| {
            ClientError::FileTransfer(format!("folder unavailable {}: {e}", dir_path.display()))
        })?;
        if !meta.is_dir() {
            return Err(ClientError::FileTransfer(
                "selected path is not a directory".into(),
            ));
        }
        let base_prefix = remote_base_dir.into();
        let folder_name = dir_path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| prismlink_media_common::sanitize_transfer_filename(s).ok())
            .unwrap_or_else(|| "folder".to_owned());
        let initial_rel = if base_prefix.is_empty() {
            folder_name
        } else if base_prefix == "@browse:" {
            format!("@browse:{folder_name}")
        } else {
            format!("{}/{folder_name}", base_prefix.trim_end_matches('/'))
        };

        // Finish scanning before scheduling any writes. An oversized or unreadable
        // folder must never appear to have been uploaded in full.
        let mut files = Vec::new();
        let mut stack = vec![(dir_path, initial_rel)];
        let scan_error = |e: std::io::Error| ClientError::FileTransfer(format!("read folder: {e}"));
        while let Some((cur_dir, cur_rel)) = stack.pop() {
            for ent in std::fs::read_dir(&cur_dir).map_err(scan_error)? {
                let ent = ent.map_err(scan_error)?;
                let kind = ent.file_type().map_err(scan_error)?;
                if kind.is_dir() {
                    let name = ent.file_name();
                    let sub = name
                        .to_str()
                        .ok_or_else(|| ClientError::FileTransfer("invalid folder name".into()))?;
                    let clean = prismlink_media_common::sanitize_transfer_filename(sub)
                        .map_err(ClientError::FileTransfer)?;
                    stack.push((ent.path(), format!("{cur_rel}/{clean}")));
                } else if kind.is_file() {
                    if files.len() == MAX_FOLDER_FILES {
                        return Err(ClientError::FileTransfer(format!(
                            "folder exceeds {MAX_FOLDER_FILES} files"
                        )));
                    }
                    files.push((ent.path(), cur_rel.clone()));
                }
            }
        }
        if files.is_empty() {
            return Err(ClientError::FileTransfer(
                "directory contains no uploadable regular files".into(),
            ));
        }
        Ok(files
            .into_iter()
            .map(|(path, dir)| self.send_file_to_dir(path, dir, rate_limit_mbps))
            .collect())
    }

    pub fn list_remote_dir(&self, path: impl Into<String>) -> u64 {
        let request_id = self.next_transfer_id.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self.cmd_tx.send(ClientCommand::FileBrowser {
            request_id,
            op: proto::FileBrowserOp::List,
            path: path.into(),
        });
        request_id
    }

    pub fn remote_mkdir(&self, path: impl Into<String>) -> u64 {
        let request_id = self.next_transfer_id.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self.cmd_tx.send(ClientCommand::FileBrowser {
            request_id,
            op: proto::FileBrowserOp::Mkdir,
            path: path.into(),
        });
        request_id
    }

    pub fn remote_delete(&self, path: impl Into<String>) -> u64 {
        let request_id = self.next_transfer_id.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self.cmd_tx.send(ClientCommand::FileBrowser {
            request_id,
            op: proto::FileBrowserOp::Delete,
            path: path.into(),
        });
        request_id
    }

    pub fn download_remote_path(&self, path: impl Into<String>) -> u64 {
        let request_id = self.next_transfer_id.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self.cmd_tx.send(ClientCommand::FileBrowser {
            request_id,
            op: proto::FileBrowserOp::Download,
            path: path.into(),
        });
        request_id
    }

    /// Update the local file switch without changing the host's permissions.
    pub fn set_file_transfer_enabled(&self, enabled: bool) {
        let _ = self
            .cmd_tx
            .send(ClientCommand::SetFileTransferEnabled(enabled));
    }

    pub fn cancel_file_transfer(&self, transfer_id: u64) {
        let _ = self
            .cmd_tx
            .send(ClientCommand::CancelFileTransfer { transfer_id });
    }

    /// Accept or decline a Host-pushed `ClientFileTransferEvent::PendingOffer` in `FileReceiveMode::Prompt`.
    pub fn respond_incoming_file_offer(&self, transfer_id: u64, accept: bool) {
        let _ = self.cmd_tx.send(ClientCommand::RespondIncomingFileOffer {
            transfer_id,
            accept,
        });
    }

    /// Run raw 48 kHz mono microphone samples through HPF + AEC3 + Noise Suppression + AGC,
    /// returning clean 10ms (`480`-sample) frames ready for post-DSP VAD, soft-knee gain, and Opus VOIP.
    pub fn process_mic_dsp_48k_mono(
        &self,
        near_mono_48k: &[f32],
    ) -> Vec<[f32; prismlink_media_common::AEC_FRAME_SAMPLES_48K]> {
        if near_mono_48k.is_empty() {
            return Vec::new();
        }
        self.voice_aec
            .lock()
            .unwrap()
            .process_near_end_48k(near_mono_48k)
    }

    /// Encode and send one clean 10ms (`480`-sample) 48 kHz mono voice frame via Opus VOIP
    /// (`OPUS_APPLICATION_VOIP` + In-Band FEC + smooth 4-frame DTX hangover) over `ChannelId::VoiceUp`.
    pub fn send_clean_voice_frame_48k_mono(
        &self,
        frame: &[f32; prismlink_media_common::AEC_FRAME_SAMPLES_48K],
        transmit: bool,
    ) {
        if !transmit {
            return;
        }
        self.last_voice_tx_ms.store(
            self.session_epoch.elapsed().as_millis() as u64 + 1,
            Ordering::Release,
        );
        let mut enc_guard = self.voice_encoder.lock().unwrap();
        if enc_guard.is_none() {
            *enc_guard = OpusAudioEncoder::new_voice(48_000, 1, 64, 15).ok();
        }
        let Some(enc) = enc_guard.as_mut() else {
            return;
        };
        let seq = self
            .voice_seq
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .wrapping_add(1);
        let ts = self
            .voice_ts_48k
            .fetch_add(480, std::sync::atomic::Ordering::Relaxed);
        let peak = frame.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        let emit_dtx = if peak >= 1e-4 {
            // Keep encoding 4 frames (40ms) after speech drops so word endings never clip
            self.voice_dtx_hangover.store(4, Ordering::Relaxed);
            false
        } else {
            let prev = self.voice_dtx_hangover.load(Ordering::Relaxed);
            if prev > 0 {
                self.voice_dtx_hangover.store(prev - 1, Ordering::Relaxed);
                false
            } else {
                true
            }
        };
        let pkt = if emit_dtx {
            EncodedAudioPacket {
                seq,
                timestamp_48k: ts,
                dtx_silence: true,
                opus_payload: Bytes::new(),
            }
        } else if let Ok(opus_payload) = enc.encode_f32(frame) {
            EncodedAudioPacket {
                seq,
                timestamp_48k: ts,
                dtx_silence: false,
                opus_payload,
            }
        } else {
            return;
        };
        let datagram = encode_audio_datagram(ChannelId::VoiceUp, &pkt);
        let _ = self
            .p0_udp_tx
            .try_send(P0UdpInput::VoiceOpusDatagram(Bytes::from(datagram)));
    }

    /// Push locally captured 48 kHz mono microphone samples through WebRTC AEC3 (aligned with
    /// downlink system audio) + 10ms mono Opus VOIP encoding -> encrypted UDP `ChannelId::VoiceUp`.
    pub fn push_mic_pcm_48k_mono(&self, near_mono_48k: &[f32]) {
        for frame in self.process_mic_dsp_48k_mono(near_mono_48k) {
            self.send_clean_voice_frame_48k_mono(&frame, true);
        }
    }

    /// Inject locally recognized (or dictated) UTF-8 text into the remote Host's focused window.
    pub fn send_asr_text(&self, utf8_text: impl Into<String>, commit_final: bool) {
        let sequence = self
            .asr_seq
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .wrapping_add(1);
        let _ = self.cmd_tx.send(ClientCommand::AsrTextInject {
            sequence,
            utf8_text: utf8_text.into(),
            commit_final,
        });
    }

    /// Notify the Host of a local clipboard change (strictly gated by SHA-256 + 500ms anti-loop lock
    /// and local clipboard direction policy; R2-M5).
    /// Returns `true` if a new lightweight offer was broadcast, `false` if suppressed.
    pub fn offer_local_clipboard(
        &self,
        sha256_hash: [u8; 32],
        formats: Vec<ClipboardFormatMeta>,
    ) -> bool {
        if !self.clipboard_enabled || self.clipboard_direction == ClipboardDirection::HostToClient {
            return false;
        }
        let decision = self.clipboard_engine.lock().unwrap().on_local_change(
            Instant::now(),
            sha256_hash,
            formats,
        );
        match decision {
            LocalClipboardDecision::BroadcastOffer(offer) => {
                let _ = self.cmd_tx.send(ClientCommand::ClipboardOffer(offer));
                true
            }
            LocalClipboardDecision::SuppressedAntiLoop => false,
        }
    }

    /// Lazily fetch the payload bytes for a previously offered remote Host clipboard item.
    pub fn request_remote_clipboard_mime(&self, offer_id: u64, mime_type: impl Into<String>) {
        if !self.clipboard_enabled || self.clipboard_direction == ClipboardDirection::ClientToHost {
            return;
        }
        let mime = mime_type.into();
        self.clipboard_engine
            .lock()
            .unwrap()
            .register_fetch_request(offer_id, mime.clone());
        let _ = self.cmd_tx.send(ClientCommand::ClipboardFetchRequest {
            offer_id,
            mime_type: mime,
            max_bytes: self.clipboard_max_bytes as u64,
        });
    }

    /// Respond to a `ClientClipboardEvent::RemoteFetchRequest` with local clipboard bytes (rate-limited <= 2 MiB/s).
    pub fn send_local_clipboard_data(
        &self,
        offer_id: u64,
        mime_type: impl Into<String>,
        data: Bytes,
    ) {
        if !self.clipboard_enabled
            || self.clipboard_direction == ClipboardDirection::HostToClient
            || data.len() > self.clipboard_max_bytes
        {
            return;
        }
        let _ = self.cmd_tx.send(ClientCommand::ClipboardSendLazyData {
            offer_id,
            mime_type: mime_type.into(),
            data,
        });
    }

    /// Request the Host to create a dynamic virtual display (Phase 5 KDE/Windows IDD/macOS CGVirtualDisplay).
    pub fn create_virtual_display(&self, width: u32, height: u32, refresh_mhz: u32, hdr: bool) {
        let _ = self.cmd_tx.send(ClientCommand::CreateVirtualDisplay {
            width,
            height,
            refresh_mhz,
            hdr,
        });
    }

    /// Destroy a previously created Host virtual display.
    pub fn destroy_virtual_display(&self, display_id: u32) {
        let _ = self
            .cmd_tx
            .send(ClientCommand::DestroyVirtualDisplay { display_id });
    }

    pub fn request_idr(&self, reason: impl Into<String>) {
        let _ = self.cmd_tx.send(ClientCommand::RequestIdr {
            stream_id: 0,
            reason: reason.into(),
        });
    }

    /// Lightweight `Send` closure for a dedicated OS decode thread to trigger PLI/RequestIdr.
    pub fn clone_pli_handle(&self) -> Box<dyn Fn(&str) + Send> {
        self.clone_pli_handle_for_stream(0)
    }

    /// Stream-scoped PLI/RequestIdr callback for primary (`0`) or secondary (`1..=3`) decode workers.
    pub fn clone_pli_handle_for_stream(&self, stream_id: u8) -> Box<dyn Fn(&str) + Send> {
        let tx = self.cmd_tx.clone();
        Box::new(move |reason: &str| {
            let _ = tx.send(ClientCommand::RequestIdr {
                stream_id,
                reason: reason.to_owned(),
            });
        })
    }

    /// Check whether the negotiated Host supports HW 4:4:4 vs SW 4:4:4 for a codec.
    pub fn codec_capability(&self, codec: VideoCodec) -> Option<VideoCodecCapability> {
        self.negotiated
            .effective_capabilities
            .as_ref()?
            .video_codecs
            .iter()
            .find(|vc| codec_from_proto(vc.codec) == codec)
            .cloned()
    }

    /// True if both Client and Host negotiated high-resolution `v120` scroll ticks (`120` = 1 detent).
    pub fn supports_high_res_scroll(&self) -> bool {
        self.negotiated
            .effective_capabilities
            .as_ref()
            .is_some_and(|c| c.supports_high_res_scroll)
    }

    /// True if both Client and Host negotiated explicit Constant Frame Rate (CFR) pacing.
    pub fn supports_constant_fps(&self) -> bool {
        self.negotiated
            .effective_capabilities
            .as_ref()
            .is_some_and(|c| c.supports_constant_fps)
    }

    pub fn reconfigure_stream(
        &self,
        preset: ScenePreset,
        mut video: StreamVideoConfig,
        audio: Option<AudioCaptureConfig>,
    ) {
        clamp_video_cfg_to_negotiated(&self.negotiated, &mut video);
        video.target_bitrate_kbps = video
            .target_bitrate_kbps
            .min(self.active_link_profile.read().unwrap().max_bitrate_kbps);
        *self.active_video_config.write().unwrap() = video.clone();
        if let Some(a) = &audio {
            *self.active_audio_layout.write().unwrap() = a.layout;
            let _ = self.audio_reconfig_tx.send((a.layout, a.frame_duration_ms));
        }
        let _ = self.cmd_tx.send(ClientCommand::Reconfigure {
            preset,
            video,
            audio,
            mute_host_speakers: None,
            abr_enabled: None,
        });
    }

    pub fn reconfigure_bitrate_kbps(&self, bitrate_kbps: u32) {
        let mut video = self.active_video_config.read().unwrap().clone();
        video.target_bitrate_kbps = bitrate_kbps.clamp(1_000, 200_000);
        self.reconfigure_stream(ScenePreset::FpsEsports, video, None);
    }

    pub fn reconfigure_preset(&self, preset: ScenePreset) {
        let cur = self.active_video_config.read().unwrap().clone();
        let mut video =
            preset.build_video_config(cur.display_id, &self.active_link_profile.read().unwrap());
        video.width = cur.width;
        video.height = cur.height;
        video.codec = cur.codec;
        if preset == ScenePreset::Studio444 {
            video.chroma = ChromaSubsampling::Yuv444;
            video.static_frame_downclock = true;
            video.fps = video.fps.min(60);
        }
        self.reconfigure_stream(preset, video, None);
    }

    pub fn reconfigure_audio_layout(&self, layout: AudioChannelLayout) {
        let cur_video = self.active_video_config.read().unwrap().clone();
        let frame_ms =
            if self.active_link_profile.read().unwrap().kind == LinkProfileKind::LanDirect {
                5
            } else {
                10
            };
        let bitrate_kbps = match layout {
            AudioChannelLayout::Stereo20 => 192,
            AudioChannelLayout::Surround51 => 384,
            AudioChannelLayout::Surround71 => 512,
        };
        let audio = AudioCaptureConfig {
            layout,
            sample_rate_hz: 48_000,
            frame_duration_ms: frame_ms,
            bitrate_kbps,
            preferred_device: None,
        };
        self.reconfigure_stream(ScenePreset::FpsEsports, cur_video, Some(audio));
    }

    pub fn disconnect(&self) {
        if self.cmd_tx.send(ClientCommand::Disconnect).is_err() {
            let _ = self.shutdown_tx.send(true);
        }
    }
}

/// Outcome of `connect_to_host`: either an active streaming session or an explicit PIN challenge.
pub enum ConnectOutcome {
    Connected(Box<ActiveClientSession>),
    PinRequired {
        host_id: NodeId,
        host_name: String,
        host_fingerprint: String,
        unattended_password_accepted: bool,
    },
}

/// Connect to a PrismLink Host:
/// 1. Happy Eyeballs concurrent RTT + Path MTU probe across candidates (or fallback to first TCP candidate).
/// 2. Strict TLS 1.3 mutual Ed25519 handshake + Protobuf `ClientHello`/`HostHello` negotiation.
/// 3. Standard RFC 5705 `export_keying_material` -> bidirectional `AES-128-GCM` UDP data plane.
/// 4. Immediate UDP `EncryptedKeepalive` NAT punch + `StartStreamRequest`.
pub async fn connect_to_host(
    client_identity: &IdentityKeypair,
    options: ConnectOptions,
) -> Result<ConnectOutcome, ClientError> {
    connect_to_host_with_progress(client_identity, options, None).await
}

/// Variant of `connect_to_host` that streams live handshake progress (such as `PendingApproval`)
/// to callers so UI surfaces never block blindly during 30s Host operator approval waits.
pub async fn connect_to_host_with_progress(
    client_identity: &IdentityKeypair,
    options: ConnectOptions,
    progress_tx: Option<mpsc::UnboundedSender<ConnectProgressEvent>>,
) -> Result<ConnectOutcome, ClientError> {
    let has_relay_fallback = options
        .relay_server
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        && options.expected_host_id.is_some();

    let mut usable_candidates: Vec<CandidateEndpoint> = options
        .candidates
        .iter()
        .filter(|ep| !prismlink_net::is_unscoped_ipv6_link_local(ep.tcp_addr))
        .cloned()
        .collect();
    usable_candidates.sort_by_key(|ep| prismlink_net::mdns_ip_sort_key(ep.tcp_addr.ip()));

    if usable_candidates.is_empty() && !has_relay_fallback {
        if !options.candidates.is_empty() {
            return Err(ClientError::Net(prismlink_net::NetError::InvalidConfig(
                "IPv6 link-local (fe80::) address lacks an interface scope ID; connect via IPv4 LAN IP instead"
                    .into(),
            )));
        }
        return Err(ClientError::Net(
            prismlink_net::NetError::NoReachableEndpoint,
        ));
    }

    // Step 1: 4-tier Happy Eyeballs probe (LAN > Tailscale P2P > Relay P2P > DERP/Relay Tunnel)
    let mut lan_refresh = roaming::resume_lan_peer(&options);
    let (mut target_ep, mut link_profile, mut link_warning, probed_rtt_ms, probe_succeeded) =
        if usable_candidates.is_empty() {
            let relay_addr = resolve_relay_addr(options.relay_server.as_deref().unwrap()).await?;
            (
                CandidateEndpoint {
                    source: EndpointSource::RelayTunnel,
                    tcp_addr: relay_addr,
                    udp_addr: relay_addr,
                    tailscale_derp_region: Some("relay".to_owned()),
                },
                LinkProfile::relay_tunnel(None),
                Some(LinkWarning::RelayTunnelActive),
                20.0,
                true,
            )
        } else {
            match roaming::select_path(&options, &mut usable_candidates, &mut lan_refresh).await {
                Ok(sel) => (
                    sel.winner.endpoint,
                    sel.winner.resolved_profile,
                    sel.winner.warning,
                    sel.winner.rtt_avg.as_secs_f32() * 1000.0,
                    true,
                ),
                Err(_) => {
                    let first = usable_candidates[0].clone();
                    let profile = default_profile_for_endpoint(&first);
                    (first, profile, None, 0.0, false)
                }
            }
        };

    // Step 2: TLS 1.3 TCP mutual Ed25519 connection (multi-candidate Happy Eyeballs + Relay fallback)
    let policy = match options.expected_host_id {
        Some(id) => PeerTrustPolicy::Pinned(id),
        None => PeerTrustPolicy::TofuOrAppAuth,
    };
    let tls_cfg = build_tls13_client_config(client_identity, policy)?;
    let connector = TlsConnector::from(tls_cfg);

    let connect_timeout = if options
        .relay_server
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        && options.expected_host_id.is_some()
    {
        Duration::from_millis(3500)
    } else {
        CLIENT_HANDSHAKE_TIMEOUT
    };
    let mut relay_ticket_opt: Option<RelayUdpTicket> = None;
    let control = if target_ep.source == EndpointSource::RelayTunnel {
        let host_id = options.expected_host_id.ok_or_else(|| {
            ClientError::AuthRejected("relay tunnel requires expected_host_id".into())
        })?;
        let (stream, ticket) = open_client_relay_tunnel(
            target_ep.tcp_addr,
            options.relay_key.as_deref(),
            &host_id.to_string(),
        )
        .await?;
        relay_ticket_opt = Some(ticket);
        ControlSocket::Tcp(stream)
    } else {
        let mut tcp_order: Vec<CandidateEndpoint> = Vec::with_capacity(usable_candidates.len() + 1);
        tcp_order.push(target_ep.clone());
        for cand in &usable_candidates {
            if !tcp_order.iter().any(|e| e.tcp_addr == cand.tcp_addr) {
                tcp_order.push(cand.clone());
            }
        }
        // A reused address can accept TCP but belong to another Host. Do
        // not cancel the other paths until a pinned handshake has succeeded.
        let verify = (options.expected_host_id.is_some()
            && (tcp_order.len() > 1 || lan_refresh.is_some()))
        .then_some(&connector);
        match roaming::connect_tcp(&tcp_order, connect_timeout, verify, lan_refresh).await {
            Ok((connected_ep, stream)) => {
                if connected_ep.tcp_addr != target_ep.tcp_addr || !probe_succeeded {
                    if connected_ep.tcp_addr != target_ep.tcp_addr {
                        info!(
                            initial_addr = %target_ep.tcp_addr,
                            connected_addr = %connected_ep.tcp_addr,
                            "Happy Eyeballs TCP failover connected via alternate candidate"
                        );
                    }
                    target_ep = connected_ep.clone();
                    link_profile = default_profile_for_endpoint(&connected_ep);
                    link_warning = if connected_ep.tailscale_derp_region.is_some() {
                        Some(LinkWarning::DerpRelayActive {
                            region: connected_ep.tailscale_derp_region.clone(),
                        })
                    } else {
                        None
                    };
                }
                stream
            }
            Err(direct_err) => {
                // Automatic fallback to configured self-hosted `prismlink-relay` if all direct TCP candidates fail!
                if let (Some(relay_spec), Some(host_id)) = (
                    options
                        .relay_server
                        .as_deref()
                        .filter(|s| !s.trim().is_empty()),
                    options.expected_host_id,
                ) {
                    let relay_addr = resolve_relay_addr(relay_spec).await?;
                    info!(
                        %relay_addr,
                        %host_id,
                        "Direct TCP unreachable across all candidates; falling back to zero-knowledge prismlink-relay tunnel"
                    );
                    let (stream, ticket) = open_client_relay_tunnel(
                        relay_addr,
                        options.relay_key.as_deref(),
                        &host_id.to_string(),
                    )
                    .await?;
                    target_ep = CandidateEndpoint {
                        source: EndpointSource::RelayTunnel,
                        tcp_addr: relay_addr,
                        udp_addr: relay_addr,
                        tailscale_derp_region: Some("relay".to_owned()),
                    };
                    link_profile = LinkProfile::relay_tunnel(None);
                    link_warning = Some(LinkWarning::RelayTunnelActive);
                    relay_ticket_opt = Some(ticket);
                    ControlSocket::Tcp(stream)
                } else {
                    return Err(ClientError::Net(prismlink_net::NetError::from(direct_err)));
                }
            }
        }
    };
    let tls_deadline = tokio::time::Instant::now() + CLIENT_HANDSHAKE_TIMEOUT;
    let tls = match control {
        ControlSocket::Verified(stream) => *stream,
        ControlSocket::Tcp(tcp) => {
            tokio::time::timeout_at(tls_deadline, start_tls(&connector, tcp))
                .await
                .map_err(|_| {
                    prismlink_net::NetError::Tls(
                        "TLS 1.3 handshake with host timed out (10s)".into(),
                    )
                })?
                .map_err(|e| prismlink_net::NetError::Tls(e.to_string()))?
        }
    };

    let (host_node_id, host_key, secrets, tls_ekm) = {
        let (_io, conn) = tls.get_ref();
        let certs = conn.peer_certificates().ok_or_else(|| {
            ClientError::Net(prismlink_net::NetError::Certificate(
                "missing host Ed25519 certificate".into(),
            ))
        })?;
        let (host_key, host_id) = extract_peer_ed25519_identity(&certs[0])?;
        let secrets = export_udp_session_secrets(conn)?;
        let tls_ekm = export_pake_channel_binding(conn)?;
        (host_id, host_key, secrets, tls_ekm)
    };

    let mut local_policy =
        device_policy::ControllerPolicy::new(options.device_policy_path.clone(), host_node_id);
    if local_policy.revoked {
        if !local_policy.can_repair {
            return Err(ClientError::AuthRejected(
                "Local device policy unavailable".into(),
            ));
        }
        if options.resume_session_id != 0
            || !options
                .pairing_pin
                .as_ref()
                .is_some_and(|pin| pin.len() == 6 && pin.bytes().all(|b| b.is_ascii_digit()))
        {
            return Ok(ConnectOutcome::PinRequired {
                host_id: host_node_id,
                host_name: target_ep.tcp_addr.to_string(),
                host_fingerprint: host_node_id.short_fingerprint(),
                unattended_password_accepted: false,
            });
        }
    }
    let (mut tcp_rx, mut tcp_tx) = tokio::io::split(tls);

    // Step 3: Send Protobuf ClientHello (hard-cut SPAKE25519 + TLS 1.3 EKM PAKE for PIN pairing)
    let mut pake_session: Option<PrismPakeSession> = None;
    let auth_method = if let Some(pin) = &options.pairing_pin {
        let (sess, client_msg) = PrismPakeSession::start_client(pin, &tls_ekm);
        pake_session = Some(sess);
        client_auth_claim::Method::PakeClientMsg(Bytes::copy_from_slice(&client_msg))
    } else if let Some(pw) = &options.unattended_password
        && (!options.require_pinned_host_for_password || options.expected_host_id.is_some())
    {
        client_auth_claim::Method::UnattendedPassword(pw.clone())
    } else if target_ep.source == EndpointSource::Tailscale {
        client_auth_claim::Method::TailscaleWhois(true)
    } else {
        client_auth_claim::Method::AlreadyPaired(true)
    };

    let client_hello = ClientHello {
        protocol_version: u32::from(PROTOCOL_VERSION),
        client_id: Bytes::copy_from_slice(client_identity.node_id().as_bytes()),
        client_name: options.client_name.clone(),
        platform: current_platform_proto() as i32,
        client_ed25519_pubkey: Bytes::copy_from_slice(&client_identity.public_key_bytes()),
        capabilities: Some(default_client_capabilities()),
        auth: Some(ClientAuthClaim {
            method: Some(auth_method),
        }),
        detected_link_profile: proto_from_link_kind(link_profile.kind) as i32,
        probed_mtu_payload: link_profile.max_udp_payload_bytes as u32,
        tailscale_derp_region: link_profile.derp_region.clone().unwrap_or_default(),
        resume_session_id: options.resume_session_id,
        resume_token: Bytes::copy_from_slice(&options.resume_token),
    };

    tokio::time::timeout_at(
        tls_deadline,
        write_tcp_mux_frame(
            &mut tcp_tx,
            &TcpMuxFrame::new(
                ChannelId::ControlSignaling,
                Bytes::from(client_hello.encode_to_vec()),
            ),
        ),
    )
    .await
    .map_err(|_| {
        ClientError::Net(prismlink_net::NetError::Tls(
            "ClientHello send timed out (10s)".into(),
        ))
    })??;

    // Step 4: Read HostHello (strictly size-bounded & hard 45s cap; max 1 PakeChallenge & 1 PendingApproval)
    let mut read_deadline = tls_deadline;
    let max_handshake_deadline = tokio::time::Instant::now() + Duration::from_secs(45);
    let mut approval_extensions: u8 = 0;
    let mut pake_verified = false;
    let host_hello = loop {
        let resp_frame = tokio::time::timeout_at(
            read_deadline,
            read_tcp_mux_frame_limited(&mut tcp_rx, PREAUTH_MAX_HOST_HELLO_BYTES),
        )
        .await
        .map_err(|_| {
            ClientError::Net(prismlink_net::NetError::Tls(
                "HostHello read timed out".into(),
            ))
        })??;
        let hello = HostHello::decode(resp_frame.payload.as_ref())
            .map_err(prismlink_protocol::ProtocolError::from)?;
        let status = AuthStatus::try_from(hello.auth_status).unwrap_or(AuthStatus::Rejected);
        if status == AuthStatus::PakeChallenge {
            let Some(sess) = pake_session.as_mut() else {
                return Err(ClientError::AuthRejected(
                    "unexpected PAKE challenge from host".into(),
                ));
            };
            if pake_verified {
                return Err(ClientError::AuthRejected(
                    "duplicate PAKE challenge from host".into(),
                ));
            }
            let hello_host_id = NodeId::try_from_slice(&hello.host_id)?;
            if hello_host_id != host_node_id
                || hello.host_ed25519_pubkey.as_ref() != host_key.as_slice()
            {
                return Err(ClientError::AuthRejected(
                    "[ERR_IDENTITY_MISMATCH] HostHello PAKE identity does not match TLS certificate".into(),
                ));
            }
            let client_confirm = sess
                .finish_client(
                    &hello.pake_server_msg,
                    &hello.pake_server_confirm,
                    &client_identity.public_key_bytes(),
                    &host_key,
                )
                .map_err(|_| {
                    ClientError::AuthRejected(
                        "[ERR_PAKE_PIN_INVALID] Pairing code verification failed (wrong or expired PIN)".into(),
                    )
                })?;
            let confirm_msg = PakeConfirm {
                client_confirm: Bytes::copy_from_slice(&client_confirm),
            };
            tokio::time::timeout_at(
                tls_deadline,
                write_tcp_mux_frame(
                    &mut tcp_tx,
                    &TcpMuxFrame::new(
                        ChannelId::ControlSignaling,
                        Bytes::from(confirm_msg.encode_to_vec()),
                    ),
                ),
            )
            .await
            .map_err(|_| {
                ClientError::Net(prismlink_net::NetError::Tls(
                    "PakeConfirm send timed out".into(),
                ))
            })??;
            pake_verified = true;
            continue;
        }
        if status == AuthStatus::PendingApproval {
            if approval_extensions >= 1 {
                return Err(ClientError::AuthRejected(
                    "host sent repeated PendingApproval states".into(),
                ));
            }
            approval_extensions += 1;
            info!(
                host = %hello.host_name,
                detail = %hello.auth_message,
                "Waiting for Host operator session approval..."
            );
            if let Some(ref ptx) = progress_tx {
                let _ = ptx.send(ConnectProgressEvent::PendingApproval {
                    host_name: hello.host_name.clone(),
                    detail: hello.auth_message.clone(),
                    timeout_secs: 30,
                });
            }
            // Host approval window is up to 30s; allow 35s client-side wait bounded by hard 45s cap.
            read_deadline =
                (tokio::time::Instant::now() + Duration::from_secs(35)).min(max_handshake_deadline);
            continue;
        }
        break hello;
    };

    let auth_status = AuthStatus::try_from(host_hello.auth_status).unwrap_or(AuthStatus::Rejected);
    match auth_status {
        AuthStatus::Accepted => {
            if options.pairing_pin.is_some() && !pake_verified {
                return Err(ClientError::AuthRejected(
                    "[ERR_PROTOCOL_UPGRADE_REQUIRED] host skipped PAKE challenge during PIN pairing; update both devices to PrismLink 0.3.0+".into(),
                ));
            }
        }
        AuthStatus::PinRequired => {
            return Ok(ConnectOutcome::PinRequired {
                host_id: host_node_id,
                host_name: host_hello.host_name,
                host_fingerprint: host_node_id.short_fingerprint(),
                unattended_password_accepted: host_hello.unattended_password_accepted,
            });
        }
        AuthStatus::PinInvalid => {
            let msg = if host_hello.auth_message.trim().is_empty() {
                "[ERR_PAKE_PIN_INVALID] invalid or expired pairing PIN".into()
            } else if host_hello.auth_message.contains("[ERR_") {
                host_hello.auth_message
            } else {
                format!("[ERR_PAKE_PIN_INVALID] {}", host_hello.auth_message)
            };
            return Err(ClientError::AuthRejected(msg));
        }
        AuthStatus::ApprovalDenied => {
            return Err(ClientError::ApprovalDenied(
                if host_hello.auth_message.is_empty() {
                    "connection denied by host operator".into()
                } else {
                    host_hello.auth_message
                },
            ));
        }
        _ => {
            return Err(ClientError::AuthRejected(host_hello.auth_message));
        }
    }

    let session_resume_token = host_hello.resume_token.to_vec();
    let negotiated = host_hello.session.ok_or_else(|| {
        ClientError::AuthRejected("missing NegotiatedSession in HostHello".into())
    })?;

    if options
        .pairing_pin
        .as_ref()
        .is_some_and(|pin| !pin.trim().is_empty())
    {
        let direct =
            (target_ep.source != EndpointSource::RelayTunnel).then_some(target_ep.tcp_addr.ip());
        if local_policy.can_repair && !host_hello.pairing_pin_verified {
            return Err(ClientError::AuthRejected(
                "Pair again in Collaboration with a new code from the other device".into(),
            ));
        }
        local_policy
            .remember_pairing(&host_key, &host_hello.host_name, direct)
            .map_err(|error| {
                ClientError::AuthRejected(format!("cannot persist pairing: {error}"))
            })?;
        local_policy.refresh();
        if local_policy.revoked {
            return Err(ClientError::AuthRejected(
                "Device revoked during pairing".into(),
            ));
        }
    } else {
        let direct =
            (target_ep.source != EndpointSource::RelayTunnel).then_some(target_ep.tcp_addr.ip());
        local_policy.touch_endpoint(&host_hello.host_name, direct);
    }
    // Sync client LinkProfile & MTU shard alignment from Host's negotiated decision BEFORE initializing
    // UdpCipherSession, MouseCoalescer, VideoConfig, and TelemetryHudModel (H18).
    {
        let neg_kind = proto::LinkProfileKind::try_from(negotiated.active_link_profile)
            .unwrap_or(proto::LinkProfileKind::LanDirect);
        let mut neg_prof = match neg_kind {
            proto::LinkProfileKind::LanDirect => LinkProfile::lan_direct(),
            proto::LinkProfileKind::TailscaleP2p => LinkProfile::tailscale_p2p(),
            proto::LinkProfileKind::RelayP2p => LinkProfile::relay_p2p(),
            proto::LinkProfileKind::TailscaleDerp => {
                LinkProfile::tailscale_derp(link_profile.derp_region.clone())
            }
            proto::LinkProfileKind::RelayTunnel => {
                LinkProfile::relay_tunnel(link_profile.derp_region.clone())
            }
            proto::LinkProfileKind::Unspecified => link_profile.clone(),
        };
        if negotiated.max_udp_payload_bytes >= 512 {
            let clamped =
                (negotiated.max_udp_payload_bytes as usize).min(neg_prof.max_udp_payload_bytes);
            neg_prof.set_max_udp_payload_bytes(clamped);
        }
        if neg_prof.kind != link_profile.kind {
            link_warning = match neg_prof.kind {
                LinkProfileKind::TailscaleDerp => Some(LinkWarning::DerpRelayActive {
                    region: neg_prof.derp_region.clone(),
                }),
                LinkProfileKind::RelayTunnel => Some(LinkWarning::RelayTunnelActive),
                LinkProfileKind::LanDirect => None,
                LinkProfileKind::TailscaleP2p | LinkProfileKind::RelayP2p => link_warning,
            };
        }
        link_profile = neg_prof;
    }

    // Resolve negotiated codec: when `prefer_auto_codec`:
    // - If Host advertises ANY hardware-accelerated codec, pick the highest-priority HW codec.
    // - If Host is pure-software (e.g. No-GPU VM), Guardrail #4 mandates `H264` (`libx264` ultrafast+zerolatency)
    //   first to avoid excessive software HEVC CPU load while keeping `libx265` manually selectable.
    let negotiated_codec = if options.prefer_auto_codec {
        if let Some(eff) = negotiated.effective_capabilities.as_ref() {
            if let Some(hw) = eff.video_codecs.iter().find(|vc| vc.hardware_accelerated) {
                codec_from_proto(hw.codec)
            } else if eff
                .video_codecs
                .iter()
                .any(|vc| codec_from_proto(vc.codec) == VideoCodec::H264)
            {
                VideoCodec::H264
            } else {
                eff.video_codecs
                    .first()
                    .map(|vc| codec_from_proto(vc.codec))
                    .unwrap_or_else(|| {
                        choose_negotiated_codec(&negotiated, options.preferred_codec)
                    })
            }
        } else {
            choose_negotiated_codec(&negotiated, options.preferred_codec)
        }
    } else {
        choose_negotiated_codec(&negotiated, options.preferred_codec)
    };
    let host_udp_addr = if relay_ticket_opt.is_some() {
        target_ep.udp_addr
    } else {
        SocketAddr::new(target_ep.tcp_addr.ip(), negotiated.host_udp_port as u16)
    };

    // Step 5: Bind tuned 4–8MB UDP socket and punch NAT with EncryptedKeepalive
    let bind_addr: SocketAddr = match host_udp_addr {
        SocketAddr::V4(_) => "0.0.0.0:0".parse().unwrap(),
        SocketAddr::V6(_) => "[::]:0".parse().unwrap(),
    };
    let (udp_sock, _buf_report) = bind_tuned_udp_socket(bind_addr, RECOMMENDED_UDP_BUF_BYTES)?;
    let udp_sock = Arc::new(udp_sock);
    let udp_target = Arc::new(RwLock::new(ClientUdpTarget {
        sock: udp_sock.clone(),
        dest: host_udp_addr,
        relay_ticket: relay_ticket_opt,
    }));
    let (migration_tx, mut migration_rx) = watch::channel(None);
    let (link_profile_tx, link_profile_rx) = watch::channel(link_profile.clone());
    let active_link_profile = Arc::new(RwLock::new(link_profile.clone()));

    let (tx_cipher_inner, mut rx_cipher) =
        UdpCipherSession::new(SessionRole::Client, &secrets, &link_profile).split();
    let tx_cipher = Arc::new(Mutex::new(tx_cipher_inner));

    // Complete 1-RTT Relay UDP address validation (PLRY -> PLCH -> PLCR) before media begins
    if let Some(ticket) = relay_ticket_opt {
        let _ = prime_relay_udp_binding(&udp_sock, host_udp_addr, ticket, false).await;
    }

    // Register client UDP port on Host via authenticated EncryptedKeepalive (wrapped with PLRY if relayed)
    {
        let (_, ping_wire) = tx_cipher.lock().unwrap().seal_packet(
            UdpPacketType::EncryptedKeepalive,
            outer_flags::PATH_MIGRATION,
            &[],
        )?;
        send_client_udp_datagram(&udp_target, &ping_wire).await;
    }

    // Step 6: Build StartStreamRequest aligned with negotiated capabilities (strict hw_444 / sw_444 honesty)
    let mut video_cfg = options.preset.build_video_config(0, &link_profile);
    video_cfg.width = options.target_width;
    video_cfg.height = options.target_height;
    video_cfg.fps = options.target_fps;
    video_cfg.constant_fps = options.constant_fps;
    if options.constant_fps {
        video_cfg.static_frame_downclock = false;
    }
    video_cfg.codec = negotiated_codec;
    if let Some(br) = options.bitrate_kbps {
        video_cfg.target_bitrate_kbps = br.clamp(1_000, 200_000);
    }
    if options.prefer_hdr10 {
        video_cfg.color_space = ColorSpace::Bt2020Hdr10;
    }
    if options.prefer_yuv444 {
        video_cfg.chroma = ChromaSubsampling::Yuv444;
    }
    clamp_video_cfg_to_negotiated(&negotiated, &mut video_cfg);

    let audio_layout = choose_negotiated_audio_layout(&negotiated, options.preferred_audio_layout);
    let audio_frame_ms = if link_profile.kind == LinkProfileKind::LanDirect {
        5u16
    } else {
        10u16
    };
    let audio_bitrate_kbps = match audio_layout {
        AudioChannelLayout::Stereo20 => 192,
        AudioChannelLayout::Surround51 => 384,
        AudioChannelLayout::Surround71 => 512,
    };
    let audio_cfg = AudioCaptureConfig {
        layout: audio_layout,
        sample_rate_hz: 48_000,
        frame_duration_ms: audio_frame_ms,
        bitrate_kbps: audio_bitrate_kbps,
        preferred_device: None,
    };

    let clip_dir_proto: u32 = match options.clipboard_direction {
        ClipboardDirection::Bidirectional => 0,
        ClipboardDirection::ClientToHost => 1,
        ClipboardDirection::HostToClient => 2,
    };

    let start_env = ControlEnvelope {
        payload: Some(control_envelope::Payload::StartStream(
            proto::StartStreamRequest {
                preset: proto_from_preset(options.preset) as i32,
                video: Some(video_cfg_to_proto(&video_cfg)),
                audio: Some(audio_cfg_to_proto(&audio_cfg)),
                enable_voice_uplink: true,
                enable_clipboard_sync: options.clipboard_enabled,
                mute_host_speakers: options.mute_host_speakers,
                abr_enabled: options.abr_enabled,
                enable_camera_uplink: options.enable_camera_uplink,
                app_id: options.app_id.clone(),
                quit_app_on_disconnect: options.quit_app_on_disconnect,
                clipboard_direction: clip_dir_proto,
                request_auto_unlock: options.request_auto_unlock,
            },
        )),
    };
    write_tcp_mux_frame(
        &mut tcp_tx,
        &TcpMuxFrame::new(
            ChannelId::ControlSignaling,
            Bytes::from(start_env.encode_to_vec()),
        ),
    )
    .await?;

    // Send a second UDP PATH_MIGRATION registration datagram right after StartStreamRequest
    // to absorb single first-hop UDP loss on cold Wi-Fi / Tailscale / NAT paths.
    let ping_wire2 = {
        tx_cipher
            .lock()
            .unwrap()
            .seal_packet(
                UdpPacketType::EncryptedKeepalive,
                outer_flags::PATH_MIGRATION,
                &[],
            )
            .ok()
            .map(|(_, w)| w)
    };
    if let Some(wire) = ping_wire2 {
        send_client_udp_datagram(&udp_target, &wire).await;
    }

    let tcp_tx = Arc::new(tokio::sync::Mutex::new(tcp_tx));

    info!(
        host = %host_hello.host_name,
        %host_node_id,
        session_id = format_args!("0x{:016x}", secrets.session_id),
        codec = ?video_cfg.codec,
        chroma = ?video_cfg.chroma,
        color_space = ?video_cfg.color_space,
        ?audio_layout,
        profile = ?link_profile.kind,
        %host_udp_addr,
        "PrismLink stream session started"
    );

    let (video_tx, video_rx) = crossbeam_channel::bounded::<ReassembledVideoFrame>(4);
    let video_streams: VideoStreamRegistry = Arc::new(Mutex::new(HashMap::new()));
    let (audio_tx, audio_rx) = crossbeam_channel::bounded::<AudioPcmFrame>(24);
    let (haptics_tx, haptics_rx) = crossbeam_channel::bounded::<GamepadHapticsEvent>(32);
    let (clipboard_tx, clipboard_rx) = crossbeam_channel::bounded::<ClientClipboardEvent>(64);
    let (file_event_tx, file_event_rx) =
        crossbeam_channel::bounded::<ClientFileTransferEvent>(transfers::EVENT_CAPACITY);
    let (file_browser_tx, file_browser_rx) =
        crossbeam_channel::bounded::<ClientFileBrowserResponse>(32);
    let (power_result_tx, power_result_rx) = crossbeam_channel::bounded::<ClientPowerResult>(16);
    let (chat_tx, chat_rx) = crossbeam_channel::bounded::<ClientChatMessage>(64);
    let (annotation_tx, annotation_rx) = crossbeam_channel::bounded::<ClientAnnotationEvent>(128);
    let (p0_udp_tx, mut p0_udp_rx) = mpsc::channel::<P0UdpInput>(1024);
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<ClientCommand>();
    let client_clipboard_enabled = options.clipboard_enabled;
    let client_clipboard_direction = options.clipboard_direction;
    let client_clipboard_max_bytes =
        (options.clipboard_max_mb.clamp(1, 256) as usize) * 1024 * 1024;
    let client_file_transfer_enabled = options.file_transfer_enabled;
    let client_file_receive_mode = options.file_receive_mode;
    let client_file_save_dir_shared = Arc::new(RwLock::new(options.file_save_dir.clone()));
    let client_file_save_dir_task = client_file_save_dir_shared.clone();
    let client_file_max_bytes = u64::from(options.file_max_mb.max(1)) * 1024 * 1024;
    let client_file_rate_limit = options.file_rate_limit_mbps.clamp(5, 100);
    let (audio_reconfig_tx, mut audio_reconfig_rx) =
        mpsc::unbounded_channel::<(AudioChannelLayout, u16)>();
    let (audio_pkt_tx, mut audio_pkt_rx) = mpsc::channel::<EncodedAudioPacket>(32);
    let (rx_tel_tx, mut rx_tel_rx) = mpsc::channel::<RxTelemetryReport>(8);
    let (pli_tx, mut pli_rx) = mpsc::channel::<(u8, String)>(16);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let audio_ref_tap: Arc<RwLock<Option<AudioReferenceTap>>> = Arc::new(RwLock::new(None));
    let audio_recorder_tap: AudioRecorderTapSlot = Arc::new(Mutex::new(None));
    let active_virtual_display_id: Arc<RwLock<Option<u32>>> = Arc::new(RwLock::new(None));
    let voice_aec = Arc::new(Mutex::new(AdaptiveVoiceAec::new(48_000)));
    let voice_tx_active = Arc::new(AtomicBool::new(false));
    let external_aec_far_end = Arc::new(AtomicBool::new(false));
    let last_voice_tx_ms = Arc::new(AtomicU64::new(0));
    let session_epoch = Instant::now();
    let camera_latest: Arc<Mutex<Option<Vec<Bytes>>>> = Arc::new(Mutex::new(None));
    let camera_notify = Arc::new(Notify::new());
    let mut clip_engine_init = ClipboardSyncEngine::new();
    clip_engine_init.set_max_item_bytes(client_clipboard_max_bytes);
    let clipboard_engine = Arc::new(Mutex::new(clip_engine_init));
    let active_video_config = Arc::new(RwLock::new(video_cfg.clone()));
    let active_audio_layout = Arc::new(RwLock::new(audio_layout));
    let session_permissions = Arc::new(RwLock::new(
        local_policy.cap(ClientSessionPermissions::default()),
    ));
    let privacy_supported_init = negotiated
        .effective_capabilities
        .as_ref()
        .is_some_and(|c| c.supports_privacy_mode);
    let privacy_status = Arc::new(RwLock::new(ClientPrivacyStatus {
        black_screen: false,
        lock_physical_input: false,
        supported: privacy_supported_init,
        detail: String::new(),
    }));
    let tx_privacy_status = privacy_status.clone();

    let telemetry = Arc::new(RwLock::new(TelemetryHudModel::new(
        link_profile.kind,
        link_profile.max_udp_payload_bytes,
    )));
    {
        let mut t = telemetry.write().unwrap();
        t.derp_region = link_profile.derp_region.clone();
        if probe_succeeded && probed_rtt_ms > 0.0 {
            t.update_rtt_ewma(probed_rtt_ms, RttSource::UdpDataPath);
        }
    }

    // Shared encrypted UDP data-path RTT ping/pong tracking between UDP RX (Task 2) and Control (Task 4).
    let udp_rtt_pending: Arc<Mutex<Option<(u64, Instant)>>> = Arc::new(Mutex::new(None));
    let last_udp_pong_at: Arc<Mutex<Option<Instant>>> = Arc::new(Mutex::new(None));

    let discrete_tx = Arc::new(Mutex::new(DiscreteInputSender::new()));

    // Task 1: Dedicated Audio Decode + Gated AEC3 Reference task (off video UDP RX hot loop!)
    {
        let aud_telemetry = telemetry.clone();
        let aud_evict = audio_rx.clone();
        let aud_tap = audio_ref_tap.clone();
        let aud_aec = voice_aec.clone();
        let aud_voice_active = voice_tx_active.clone();
        let aud_external_aec = external_aec_far_end.clone();
        let mut aud_shutdown = shutdown_rx.clone();
        tokio::spawn(async move {
            let mut audio_jitter = AudioJitterDecoder::new(audio_layout, audio_frame_ms).ok();
            loop {
                tokio::select! {
                    _ = aud_shutdown.changed() => break,
                    Some((new_layout, new_frame_ms)) = audio_reconfig_rx.recv() => {
                        audio_jitter = AudioJitterDecoder::new(new_layout, new_frame_ms).ok();
                    }
                    Some(pkt) = audio_pkt_rx.recv() => {
                        if let Some(jitter) = &mut audio_jitter {
                            let frames = jitter.push_and_decode(pkt);
                            {
                                let mut t = aud_telemetry.write().unwrap();
                                t.waterfall.audio_buffer_ms = jitter.buffered_ms();
                                t.audio_fec_recovered = jitter.packets_fec_recovered;
                            }
                            let tap = aud_tap.read().unwrap().clone();
                            let feed_aec = !aud_external_aec.load(Ordering::Acquire)
                                && aud_voice_active.load(Ordering::Acquire);
                            for pcm in frames {
                                if feed_aec {
                                    aud_aec
                                        .lock()
                                        .unwrap()
                                        .feed_far_end_interleaved(&pcm.samples, pcm.channels);
                                }
                                if let Some(cb) = &tap {
                                    cb(&pcm);
                                }
                                let mut to_send = pcm;
                                while let Err(TrySendError::Full(ret)) = audio_tx.try_send(to_send) {
                                    to_send = ret;
                                    if aud_evict.try_recv().is_err() {
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        });
    }

    let disconnected = Arc::new(AtomicBool::new(false));
    let first_video_frame_received = Arc::new(AtomicBool::new(false));
    let udp_rx_packets = Arc::new(AtomicU64::new(0));
    let disconnect_reason: Arc<RwLock<Option<ClientDisconnectReason>>> =
        Arc::new(RwLock::new(None));
    let control_state = Arc::new(RwLock::new(ClientControlState::default()));
    let cursor_capture_state = Arc::new(RwLock::new(ClientCursorCaptureState::default()));
    let (control_handoff_tx, control_handoff_rx) =
        crossbeam_channel::bounded::<ClientControlHandoffEvent>(16);
    let (active_stream_config_tx, active_stream_config_rx) =
        crossbeam_channel::bounded::<StreamVideoConfig>(8);
    let (cursor_capture_tx, cursor_capture_rx) =
        crossbeam_channel::bounded::<ClientCursorCaptureState>(8);

    // Task 2: Lock-free UDP Rx task (supports hot UDP socket rebind + transparent PLRY relay unwrap!)
    let network_changed = Arc::new(Notify::new());
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    if relay_ticket_opt.is_none() {
        tokio::spawn(route::watch_direct(
            udp_target.clone(),
            network_changed.clone(),
            shutdown_rx.clone(),
        ));
    }
    let rx_network_changed = network_changed.clone();
    let rx_udp_target = udp_target.clone();
    let rx_commands = cmd_tx.downgrade();
    let rx_tx_cipher = tx_cipher.clone();
    let rx_telemetry = telemetry.clone();
    let rx_discrete = discrete_tx.clone();
    let input_path_restored = Arc::new(Notify::new());
    let rx_path_restored = input_path_restored.clone();
    let rx_video_streams = video_streams.clone();
    let rx_audio_rec_tap = audio_recorder_tap.clone();
    let rx_udp_rtt_pending = udp_rtt_pending.clone();
    let rx_last_udp_pong_at = last_udp_pong_at.clone();
    let rx_disconnected = disconnected.clone();
    let rx_first_video = first_video_frame_received.clone();
    let rx_udp_pkts = udp_rx_packets.clone();
    let rx_disconnect_reason = disconnect_reason.clone();
    let rx_shutdown_tx = shutdown_tx.clone();
    let rx_session_epoch = session_epoch;
    let stream0_vtx = video_tx;
    let stream0_vevict = video_rx.clone();
    let mut rx_shutdown = shutdown_rx.clone();
    tokio::spawn(async move {
        let mut stream0_engine = VideoReceiveEngine::new();
        let mut buf = vec![0u8; 2048];
        let mut plaintext = Vec::with_capacity(2048);
        let mut wire_scratch = Vec::with_capacity(2048);
        let mut last_frame_at: Option<Instant> = None;
        let mut bytes_in_window: u64 = 0;
        let mut window_start = Instant::now();
        let mut tel_window_start = Instant::now();
        let mut max_rx_seq: Option<u64> = None;
        let mut window_rx_pkts: u32 = 0;
        let mut window_expected_pkts: u32 = 0;
        let mut prev_fec_recovered: u64 = 0;
        let mut prev_unrecovered_gaps: u64 = 0;
        let mut last_pkt_arrival: Option<Instant> = None;
        let mut last_inter_arrival_us: Option<f64> = None;
        let mut jitter_us_est: f64 = 0.0;
        let mut rx_udp = rx_udp_target.read().unwrap().sock.clone();
        let mut candidate: Option<migration::Candidate> = None;
        let mut last_path_reply: Option<Instant> = None;
        let mut retried_after_gap = None;
        let mut stall_check = tokio::time::interval(Duration::from_secs(2));
        stall_check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = rx_shutdown.changed() => break,
                // Once a response is in flight the Host may already be switching
                // egress. Finish that handoff before probing the latest request.
                changed = migration_rx.changed(), if !candidate.as_ref().is_some_and(|p| p.answered) => {
                    if changed.is_err() { break; }
                    if let Some((dest, profile)) = migration_rx.borrow_and_update().clone() {
                        candidate = migration::Candidate::bind(dest, Some(profile));
                    }
                }
                // Coalesce route changes while validating a candidate. A relay
                // ticket is bound to its transport, never probe it as direct UDP.
                _ = rx_network_changed.notified(), if candidate.is_none() => {
                    let active = rx_udp_target.read().unwrap();
                    if active.relay_ticket.is_none() {
                        candidate = migration::Candidate::bind(active.dest, None);
                    }
                }
                _ = stall_check.tick() => {
                    // Video can still arrive when the uplink mapping has
                    // expired. Require prior pong support and at least four
                    // missing 500ms replies before testing a fresh socket.
                    if candidate.is_none()
                        && rx_first_video.load(Ordering::Acquire)
                        && last_path_reply.is_some_and(|at| at.elapsed() >= Duration::from_secs(2))
                    {
                        let active = rx_udp_target.read().unwrap();
                        if active.relay_ticket.is_none() {
                            candidate = migration::Candidate::bind(active.dest, None);
                            stall_check.reset_after(Duration::from_secs(8));
                        }
                    }
                }
                res = migration::receive(&rx_udp, &mut candidate, &rx_tx_cipher, &mut buf) => {
                    let Some((first_n, first_from, probing)) = res else { continue };
                    let mut n = first_n;
                    let mut from = first_from;
                    // Greedy non-blocking batch drain (up to 64 datagrams per wakeup) to absorb
                    // high-bitrate 120fps IDR bursts without per-packet Tokio scheduling stalls.
                    for batch_idx in 0..64usize {
                        if batch_idx > 0 {
                            if probing { break; }
                            match rx_udp.try_recv_from(&mut buf) {
                                Ok((next_n, next_from)) => {
                                    n = next_n;
                                    from = next_from;
                                }
                                Err(_) => break,
                            }
                        }
                        let raw = &buf[..n];
                        if let Some((tid, dir_h2c, challenge_nonce)) = decode_relay_challenge(raw) {
                            let cur = rx_udp_target.read().unwrap().clone();
                            if !probing && from == cur.dest
                                && let Some(ticket) = cur.relay_ticket
                                && ticket.ticket_id == tid
                                && !dir_h2c
                            {
                                let resp = encode_relay_response(ticket, false, challenge_nonce);
                                let _ = rx_udp.send_to(&resp, cur.dest).await;
                            }
                            continue;
                        }
                        let pkt = if let Some((_tid, _dir, _tok, inner)) = unwrap_relay_udp_packet(raw) {
                            inner
                        } else {
                            raw
                        };
                        let Ok(outer) = rx_cipher.open_packet_into(pkt, &mut plaintext) else {
                            continue;
                        };

                        // Always account for EVERY verified outer packet_seq (including EncryptedKeepalive
                        // RTT Pongs and PathChallenges) BEFORE early `continue`, so control/keepalive
                        // packets never create 1-packet phantom loss gaps on static/VFR screens (Bug #1).
                        rx_udp_pkts.fetch_add(1, Ordering::Relaxed);
                        window_rx_pkts = window_rx_pkts.saturating_add(1);
                        match max_rx_seq {
                            None => {
                                max_rx_seq = Some(outer.packet_seq);
                                window_expected_pkts = window_expected_pkts.saturating_add(1);
                            }
                            Some(prev_max) => {
                                if outer.packet_seq > prev_max {
                                    let delta = (outer.packet_seq - prev_max).min(1024) as u32;
                                    window_expected_pkts =
                                        window_expected_pkts.saturating_add(delta);
                                    max_rx_seq = Some(outer.packet_seq);
                                }
                            }
                        }

                        if probing && outer.pkt_type != UdpPacketType::PathChallenge {
                            let Some(path) = candidate.take_if(|p| p.confirmed(outer.pkt_type, &plaintext))
                            else { continue };
                            stall_check.reset();
                            if last_path_reply.is_some() {
                                last_path_reply = Some(Instant::now());
                            }
                            rx_udp = path.target.sock.clone();
                            *rx_udp_target.write().unwrap() = path.target;
                            // The bounded input retries can expire during an
                            // outage. Wake them only after the path is verified.
                            if rx_discrete.lock().unwrap().unacked_len() != 0 {
                                rx_path_restored.notify_one();
                            }
                            if let Some(commands) = rx_commands.upgrade() {
                                if let Some(profile) = path.profile {
                                    let _ = commands.send(ClientCommand::OfferUdpProfile(profile));
                                }
                                let _ = commands.send(ClientCommand::RequestIdr {
                                    stream_id: 0,
                                    reason: "udp-path-restored".into(),
                                });
                            }
                        }

                        // Encrypted UDP data-path keepalive sub-opcodes:
                        // - `[0x02, nonce_u64_be]`: RTT Pong (media-path RTT without TCP lock contention)
                        // - `[0x03, reason_u8]`: Redundant 3x graceful Host shutdown/kick burst
                        if outer.pkt_type == UdpPacketType::EncryptedKeepalive {
                            if plaintext.len() >= 9 && plaintext[0] == 0x02 {
                                let pong_nonce = u64::from_be_bytes([
                                    plaintext[1],
                                    plaintext[2],
                                    plaintext[3],
                                    plaintext[4],
                                    plaintext[5],
                                    plaintext[6],
                                    plaintext[7],
                                    plaintext[8],
                                ]);
                                // Late authenticated pongs confirm the uplink even
                                // when a newer nonce owns the RTT sample slot.
                                if !probing && pong_nonce != 0 {
                                    // A short outage can exhaust input retries
                                    // without triggering a socket change. Give
                                    // each outstanding head one new retry window
                                    // when regular 500ms replies resume.
                                    let now = Instant::now();
                                    if last_path_reply.is_none_or(|prev|
                                        now.duration_since(prev) >= Duration::from_millis(750))
                                    {
                                        let pending = rx_discrete.lock().unwrap().oldest_unacked_seq();
                                        if pending.is_some() && retried_after_gap != pending {
                                            rx_path_restored.notify_one();
                                        }
                                        retried_after_gap = pending;
                                    }
                                    last_path_reply = Some(now);
                                }
                                let measured_ms = {
                                    let mut slot = rx_udp_rtt_pending.lock().unwrap();
                                    if let Some((expected, sent_at)) = *slot
                                        && expected == pong_nonce
                                    {
                                        *slot = None;
                                        Some(sent_at.elapsed().as_secs_f32() * 1000.0)
                                    } else {
                                        None
                                    }
                                };
                                if let Some(rtt_ms) = measured_ms {
                                    *rx_last_udp_pong_at.lock().unwrap() = Some(Instant::now());
                                    rx_telemetry
                                        .write()
                                        .unwrap()
                                        .update_rtt_ewma(rtt_ms, RttSource::UdpDataPath);
                                }
                            } else if plaintext.len() >= 2 && plaintext[0] == 0x03 {
                                let reason_info = decode_disconnect_reason_u8(plaintext[1]);
                                {
                                    let mut slot = rx_disconnect_reason.write().unwrap();
                                    if slot.is_none() {
                                        *slot = Some(reason_info);
                                    }
                                }
                                rx_disconnected.store(true, Ordering::Release);
                                let _ = rx_shutdown_tx.send(true);
                                break;
                            }
                            continue;
                        }

                        // Respond to Host UDP PATH_CHALLENGE immediately so path migration validates (M-2)
                        if outer.pkt_type == UdpPacketType::PathChallenge {
                            if plaintext.len() >= 8 {
                                let ok = rx_tx_cipher
                                    .lock()
                                    .unwrap()
                                    .seal_packet_into(
                                        UdpPacketType::PathResponse,
                                        0,
                                        &plaintext[..8],
                                        &mut wire_scratch,
                                    )
                                    .is_ok();
                                if ok {
                                    if probing {
                                        if let Some(path) = candidate.as_mut() {
                                            path.respond(&wire_scratch).await;
                                        }
                                    } else {
                                        send_client_udp_datagram(&rx_udp_target, &wire_scratch).await;
                                    }
                                }
                            }
                            continue;
                        }

                        // Track RFC 3550 inter-arrival jitter on media packets
                        let now_pkt = Instant::now();
                        if let Some(prev_arr) = last_pkt_arrival {
                            let dt_us = now_pkt.saturating_duration_since(prev_arr).as_micros() as f64;
                            if let Some(prev_dt) = last_inter_arrival_us {
                                let d = (dt_us - prev_dt).abs();
                                jitter_us_est += (d - jitter_us_est) / 16.0;
                            }
                            last_inter_arrival_us = Some(dt_us);
                        }
                        last_pkt_arrival = Some(now_pkt);

                        bytes_in_window += n as u64;
                        let elapsed = now_pkt.saturating_duration_since(window_start);
                        if elapsed >= Duration::from_millis(500) {
                            let mbps = (bytes_in_window as f32 * 8.0) / (elapsed.as_secs_f32() * 1_000_000.0);
                            rx_telemetry.write().unwrap().bitrate_mbps = mbps;
                            bytes_in_window = 0;
                            window_start = now_pkt;
                        }

                        if !plaintext.is_empty() {
                            match ChannelId::from_u8(plaintext[0]) {
                                Ok(ChannelId::VideoDown) => {
                                    if let Ok((hdr, payload)) =
                                        VideoFecShard::decode_inner_parts(&plaintext)
                                    {
                                        let sid = hdr.stream_id;
                                        if sid == 0 {
                                            if let Ok(outcome) =
                                                stream0_engine.ingest_verified_parts(hdr, payload)
                                            {
                                                if outcome.request_idr {
                                                    let _ = pli_tx.try_send((
                                                        0,
                                                        "unrecovered-frame-gap".into(),
                                                    ));
                                                }
                                                if let Some(frame) = outcome.frame {
                                                    rx_first_video.store(true, Ordering::Release);
                                                    let now = now_pkt;
                                                    if let Some(prev) = last_frame_at {
                                                        let dt_ms = now
                                                            .saturating_duration_since(prev)
                                                            .as_secs_f32()
                                                            * 1000.0;
                                                        let mut t = rx_telemetry.write().unwrap();
                                                        t.push_frame_time_ms(dt_ms);
                                                        t.fec_recovered_shards = stream0_engine
                                                            .total_fec_recovered_shards();
                                                    }
                                                    last_frame_at = Some(now);
                                                    if push_latest_video(
                                                        &stream0_vtx,
                                                        &stream0_vevict,
                                                        frame,
                                                    ) {
                                                        stream0_engine.wait_for_keyframe();
                                                        let _ = pli_tx.try_send((
                                                            0,
                                                            "client-rx-queue-eviction".into(),
                                                        ));
                                                    }
                                                }
                                            }
                                        } else {
                                            let mut streams = rx_video_streams.lock().unwrap();
                                            if let Some((engine, vtx, vevict)) = streams.get_mut(&sid)
                                                && let Ok(outcome) =
                                                    engine.ingest_verified_parts(hdr, payload)
                                            {
                                                if outcome.request_idr {
                                                    let _ = pli_tx.try_send((
                                                        sid,
                                                        "unrecovered-frame-gap".into(),
                                                    ));
                                                }
                                                if let Some(frame) = outcome.frame
                                                    && push_latest_video(vtx, vevict, frame)
                                                {
                                                    engine.wait_for_keyframe();
                                                    let _ = pli_tx.try_send((
                                                        sid,
                                                        "client-rx-queue-eviction".into(),
                                                    ));
                                                }
                                            }
                                        }
                                    }
                                }
                                Ok(ChannelId::AudioDown) => {
                                    if let Ok((ChannelId::AudioDown, pkt)) = decode_audio_datagram(&plaintext) {
                                        if !pkt.dtx_silence
                                            && !pkt.opus_payload.is_empty()
                                            && let Some(tap) = rx_audio_rec_tap.lock().unwrap().as_ref()
                                        {
                                            let pts_us = rx_session_epoch.elapsed().as_micros() as u64;
                                            let _ = tap.try_send((pkt.opus_payload.clone(), pts_us));
                                        }
                                        let _ = audio_pkt_tx.try_send(pkt);
                                    }
                                }
                                Ok(ChannelId::HapticsDown) => {
                                    if let Ok((_seq, ev)) = decode_haptics_datagram(&plaintext) {
                                        let _ = haptics_tx.try_send(ev);
                                    }
                                }
                                Ok(ChannelId::DiscreteInput) => {
                                    if let Ok(hdr) = DiscreteInputInnerHeader::decode(&plaintext) {
                                        let retransmit = rx_discrete.lock().unwrap().on_peer_ack(
                                            hdr.peer_ack_seq,
                                            hdr.peer_ack_bitmap,
                                            0,
                                            0,
                                        );
                                        if retransmit.is_none() {
                                            retried_after_gap = None;
                                        }
                                        if let Some(pkt) = retransmit {
                                            let ok = rx_tx_cipher
                                                .lock()
                                                .unwrap()
                                                .seal_packet_into(
                                                    UdpPacketType::EncryptedData,
                                                    0,
                                                    &pkt,
                                                    &mut wire_scratch,
                                                )
                                                .is_ok();
                                            if ok {
                                                send_client_udp_datagram(&rx_udp_target, &wire_scratch).await;
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }

                        // Emit 250 ms telemetry report to activate Host ABR & dynamic RS-FEC!
                        if now_pkt.saturating_duration_since(tel_window_start) >= Duration::from_millis(250) {
                            tel_window_start = now_pkt;
                            let (dropped_incomplete, cur_gaps, cur_fec) = (
                                stream0_engine.take_dropped_incomplete_frames(),
                                stream0_engine.unrecovered_frame_gaps(),
                                stream0_engine.total_fec_recovered_shards(),
                            );
                            let delta_gaps = cur_gaps.saturating_sub(prev_unrecovered_gaps) as u32;
                            prev_unrecovered_gaps = cur_gaps;
                            let delta_fec = cur_fec.saturating_sub(prev_fec_recovered) as u32;
                            prev_fec_recovered = cur_fec;

                            let loss_ppm = if window_expected_pkts > 0 && window_expected_pkts > window_rx_pkts {
                                let lost = u64::from(window_expected_pkts - window_rx_pkts);
                                ((lost * 1_000_000) / u64::from(window_expected_pkts)).min(1_000_000) as u32
                            } else {
                                0
                            };
                            window_rx_pkts = 0;
                            window_expected_pkts = 0;

                            let _ = rx_tel_tx.try_send(RxTelemetryReport {
                                packet_loss_ppm: loss_ppm,
                                jitter_us: jitter_us_est.min(500_000.0) as u32,
                                fec_recovered_packets: delta_fec,
                                unrecovered_frames: dropped_incomplete.saturating_add(delta_gaps),
                            });
                        }
                    }
                }
            }
        }
    });

    // Task 3: Dedicated High-Priority P0 UDP Input/Voice + Tail-Flush Coalescer
    // (Camera uplink is isolated in Task 3b below so multi-chunk camera frames never delay P0 input.)
    {
        let p0_udp_target = udp_target.clone();
        let p0_cipher = tx_cipher.clone();
        let p0_discrete = discrete_tx.clone();
        let mut p0_profile_rx = link_profile_rx;
        let mut p0_shutdown = shutdown_rx.clone();
        tokio::spawn(async move {
            let mut coalescer = MouseCoalescer::from_profile(&p0_profile_rx.borrow());
            let mut input_seq: u16 = 0;
            let mut wire_buf = Vec::with_capacity(2048);
            let mut hf_buf = [0u8; 64];
            let mut flush_armed = false;
            let flush_sleep = tokio::time::sleep(Duration::from_secs(3600));
            tokio::pin!(flush_sleep);
            // Bounded tail-retransmit timer so a lost final KeyUp/ButtonUp is recovered without
            // waiting for another discrete event (H-4).
            let mut discrete_retry_armed = false;
            let mut discrete_retry_seq: Option<u16> = None;
            let mut discrete_retry_attempts: u8 = 0;
            let discrete_retry_sleep = tokio::time::sleep(Duration::from_secs(3600));
            tokio::pin!(discrete_retry_sleep);

            loop {
                tokio::select! {
                    biased;
                    _ = p0_shutdown.changed() => {
                        // Drain any queued key/button release events so disconnect never leaves
                        // held modifiers stuck on the Host.
                        while let Ok(inp) = p0_udp_rx.try_recv() {
                            if let P0UdpInput::Discrete(ev) = inp {
                                let inner = p0_discrete.lock().unwrap().push_and_build_packet(ev, 0, 0);
                                if p0_cipher
                                    .lock()
                                    .unwrap()
                                    .seal_packet_into(
                                        UdpPacketType::EncryptedData,
                                        0,
                                        &inner,
                                        &mut wire_buf,
                                    )
                                    .is_ok()
                                {
                                    send_client_udp_datagram(&p0_udp_target, &wire_buf).await;
                                }
                            }
                        }
                        break;
                    }
                    Ok(()) = p0_profile_rx.changed() => {
                        let new_prof = p0_profile_rx.borrow().clone();
                        coalescer.update_profile(&new_prof);
                    }
                    _ = input_path_restored.notified() => {
                        // Reuse the existing sequence numbers and SACK window.
                        // No later key event is required to release a held key.
                        discrete_retry_armed = true;
                        discrete_retry_attempts = 0;
                        discrete_retry_sleep.as_mut().reset(tokio::time::Instant::now());
                    }
                    Some(inp) = p0_udp_rx.recv() => {
                        match inp {
                            P0UdpInput::RelativeMouse { dx, dy } => {
                                let now = Instant::now();
                                if let Some(rec) = coalescer.push(now, dx, dy) {
                                    input_seq = input_seq.wrapping_add(1);
                                    let ts = session_epoch.elapsed().as_micros() as u32;
                                    if let Ok(inner) = encode_high_freq_batch_into(input_seq, ts, &[rec], &mut hf_buf)
                                        && p0_cipher.lock().unwrap().seal_packet_into(
                                            UdpPacketType::EncryptedData, 0, inner, &mut wire_buf
                                        ).is_ok()
                                    {
                                        send_client_udp_datagram(&p0_udp_target, &wire_buf).await;
                                    }
                                }
                                if coalescer.has_pending() && !flush_armed {
                                    flush_sleep.as_mut().reset(
                                        tokio::time::Instant::now() + coalescer.coalesce_interval(),
                                    );
                                    flush_armed = true;
                                } else if !coalescer.has_pending() {
                                    flush_armed = false;
                                }
                            }
                            P0UdpInput::AbsoluteMouse { norm_x_u16, norm_y_u16, display_id } => {
                                // Drop any pending coalesced relative delta so an old relative tick
                                // never fires AFTER switching into absolute Office mode.
                                if coalescer.has_pending() {
                                    coalescer.clear();
                                    flush_armed = false;
                                }
                                input_seq = input_seq.wrapping_add(1);
                                let ts = session_epoch.elapsed().as_micros() as u32;
                                if let Ok(inner) = encode_high_freq_batch_into(
                                    input_seq,
                                    ts,
                                    &[HighFreqInputRecord::AbsoluteMouse {
                                        norm_x_u16,
                                        norm_y_u16,
                                        display_id,
                                    }],
                                    &mut hf_buf,
                                ) && p0_cipher.lock().unwrap().seal_packet_into(
                                    UdpPacketType::EncryptedData, 0, inner, &mut wire_buf
                                ).is_ok() {
                                    send_client_udp_datagram(&p0_udp_target, &wire_buf).await;
                                }
                            }
                            P0UdpInput::MouseScroll { dx, dy } => {
                                input_seq = input_seq.wrapping_add(1);
                                let ts = session_epoch.elapsed().as_micros() as u32;
                                if let Ok(inner) = encode_high_freq_batch_into(
                                    input_seq,
                                    ts,
                                    &[HighFreqInputRecord::MouseScroll { dx, dy }],
                                    &mut hf_buf,
                                ) && p0_cipher.lock().unwrap().seal_packet_into(
                                    UdpPacketType::EncryptedData, 0, inner, &mut wire_buf
                                ).is_ok() {
                                    send_client_udp_datagram(&p0_udp_target, &wire_buf).await;
                                }
                            }
                            P0UdpInput::Discrete(ev) => {
                                // Flush any pending coalesced mouse delta right before a button click/key
                                let now = Instant::now();
                                if let Some(rec) = coalescer.flush_now(now) {
                                    flush_armed = false;
                                    input_seq = input_seq.wrapping_add(1);
                                    let ts = session_epoch.elapsed().as_micros() as u32;
                                    if let Ok(inner) = encode_high_freq_batch_into(input_seq, ts, &[rec], &mut hf_buf)
                                        && p0_cipher.lock().unwrap().seal_packet_into(
                                            UdpPacketType::EncryptedData, 0, inner, &mut wire_buf
                                        ).is_ok()
                                    {
                                        send_client_udp_datagram(&p0_udp_target, &wire_buf).await;
                                    }
                                }
                                let inner = p0_discrete.lock().unwrap().push_and_build_packet(ev, 0, 0);
                                if p0_cipher.lock().unwrap().seal_packet_into(
                                    UdpPacketType::EncryptedData, 0, &inner, &mut wire_buf
                                ).is_ok() {
                                    send_client_udp_datagram(&p0_udp_target, &wire_buf).await;
                                }
                                discrete_retry_armed = true;
                                discrete_retry_attempts = 0;
                                discrete_retry_seq = p0_discrete.lock().unwrap().oldest_unacked_seq();
                                discrete_retry_sleep.as_mut().reset(
                                    tokio::time::Instant::now() + Duration::from_millis(60),
                                );
                            }
                            P0UdpInput::GamepadAnalog { slot, lx, ly, rx, ry, lt, rt } => {
                                input_seq = input_seq.wrapping_add(1);
                                let ts = session_epoch.elapsed().as_micros() as u32;
                                if let Ok(inner) = encode_high_freq_batch_into(
                                    input_seq,
                                    ts,
                                    &[HighFreqInputRecord::GamepadAnalog {
                                        slot, lx, ly, rx, ry, lt, rt,
                                    }],
                                    &mut hf_buf,
                                ) && p0_cipher.lock().unwrap().seal_packet_into(
                                    UdpPacketType::EncryptedData, 0, inner, &mut wire_buf
                                ).is_ok() {
                                    send_client_udp_datagram(&p0_udp_target, &wire_buf).await;
                                }
                            }
                            P0UdpInput::GamepadImu { slot, gyro, accel } => {
                                input_seq = input_seq.wrapping_add(1);
                                let ts = session_epoch.elapsed().as_micros() as u32;
                                if let Ok(inner) = encode_high_freq_batch_into(
                                    input_seq,
                                    ts,
                                    &[HighFreqInputRecord::GamepadImu { slot, gyro, accel }],
                                    &mut hf_buf,
                                ) && p0_cipher.lock().unwrap().seal_packet_into(
                                    UdpPacketType::EncryptedData, 0, inner, &mut wire_buf
                                ).is_ok() {
                                    send_client_udp_datagram(&p0_udp_target, &wire_buf).await;
                                }
                            }
                            P0UdpInput::VoiceOpusDatagram(datagram) => {
                                if p0_cipher.lock().unwrap().seal_packet_into(
                                    UdpPacketType::EncryptedData, 0, &datagram, &mut wire_buf
                                ).is_ok() {
                                    send_client_udp_datagram(&p0_udp_target, &wire_buf).await;
                                }
                            }
                        }
                    }
                    _ = &mut flush_sleep, if flush_armed => {
                        flush_armed = false;
                        if let Some(rec) = coalescer.flush_now(Instant::now()) {
                            input_seq = input_seq.wrapping_add(1);
                            let ts = session_epoch.elapsed().as_micros() as u32;
                            if let Ok(inner) = encode_high_freq_batch_into(input_seq, ts, &[rec], &mut hf_buf)
                                && p0_cipher.lock().unwrap().seal_packet_into(
                                    UdpPacketType::EncryptedData, 0, inner, &mut wire_buf
                                ).is_ok()
                            {
                                send_client_udp_datagram(&p0_udp_target, &wire_buf).await;
                            }
                        }
                    }
                    _ = &mut discrete_retry_sleep, if discrete_retry_armed => {
                        let (oldest_seq, retransmit_pkt) = {
                            let d = p0_discrete.lock().unwrap();
                            (d.oldest_unacked_seq(), d.build_tail_retransmit(0, 0))
                        };
                        match (oldest_seq, retransmit_pkt) {
                            (Some(seq), Some(inner)) => {
                                if discrete_retry_seq != Some(seq) {
                                    discrete_retry_seq = Some(seq);
                                    discrete_retry_attempts = 0;
                                }
                                if discrete_retry_attempts < 6 {
                                    discrete_retry_attempts += 1;
                                    if p0_cipher.lock().unwrap().seal_packet_into(
                                        UdpPacketType::EncryptedData, 0, &inner, &mut wire_buf
                                    ).is_ok() {
                                        send_client_udp_datagram(&p0_udp_target, &wire_buf).await;
                                    }
                                    let backoff_ms = 60u64 * u64::from(discrete_retry_attempts);
                                    discrete_retry_sleep.as_mut().reset(
                                        tokio::time::Instant::now() + Duration::from_millis(backoff_ms),
                                    );
                                } else {
                                    discrete_retry_armed = false;
                                }
                            }
                            _ => {
                                discrete_retry_armed = false;
                                discrete_retry_seq = None;
                                discrete_retry_attempts = 0;
                            }
                        }
                    }
                }
            }
        });
    }

    // Task 3b: Dedicated Low-Priority Latest-Wins Camera Uplink Task (decoupled from P0 Input)
    {
        let cam_udp_target = udp_target.clone();
        let cam_cipher = tx_cipher.clone();
        let cam_latest = camera_latest.clone();
        let cam_notify = camera_notify.clone();
        let mut cam_shutdown = shutdown_rx.clone();
        tokio::spawn(async move {
            let mut wire_buf = Vec::with_capacity(2048);
            loop {
                tokio::select! {
                    biased;
                    _ = cam_shutdown.changed() => break,
                    _ = cam_notify.notified() => {
                        let chunks = cam_latest.lock().unwrap().take();
                        if let Some(chunks) = chunks {
                            for datagram in chunks {
                                let sealed = cam_cipher.lock().unwrap().seal_packet_into(
                                    UdpPacketType::EncryptedData,
                                    0,
                                    &datagram,
                                    &mut wire_buf,
                                );
                                if sealed.is_ok() {
                                    send_client_udp_datagram(&cam_udp_target, &wire_buf).await;
                                }
                            }
                        }
                    }
                }
            }
        });
    }

    // Task 4: Background TCP Control, ABR Telemetry Feedback, Seamless Roaming & Bidirectional File Transfer
    let tx_udp_target = udp_target.clone();
    let tx_active_profile = active_link_profile.clone();
    let tx_link_profile_tx = link_profile_tx;
    let tx_cipher_ctrl = tx_cipher.clone();
    let tx_telemetry = telemetry.clone();
    let tx_clip_engine = clipboard_engine.clone();
    let tx_clip_ev = clipboard_tx;
    let tx_file_ev = file_event_tx;
    let tx_fb_ev = file_browser_tx;
    let tx_power_ev = power_result_tx;
    let tx_chat_ev = chat_tx;
    let tx_ann_ev = annotation_tx;
    let tx_session_perms = session_permissions.clone();
    let tcp_virtual_display_id = active_virtual_display_id.clone();
    let tx_disconnected = disconnected.clone();
    let tx_first_video = first_video_frame_received.clone();
    let tx_disconnect_reason = disconnect_reason.clone();
    let tx_control_state = control_state.clone();
    let tx_cursor_capture_state = cursor_capture_state.clone();
    let tx_active_video_cfg = active_video_config.clone();
    let tx_active_audio_layout = active_audio_layout.clone();
    let tx_audio_reconfig = audio_reconfig_tx.clone();
    let tx_shutdown_sender = shutdown_tx.clone();
    let tx_udp_rtt_pending = udp_rtt_pending.clone();
    let tx_last_udp_pong_at = last_udp_pong_at.clone();
    let mut tx_shutdown = shutdown_rx.clone();
    tokio::spawn(async move {
        let mut keepalive_tick = tokio::time::interval(Duration::from_secs(2));
        let mut udp_rtt_tick = tokio::time::interval(Duration::from_millis(500));
        udp_rtt_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut ping_nonce: u64 = 1;
        let mut udp_ping_nonce: u64 = 1;
        let mut pending_ping: Option<(u64, Instant)> = None;
        let mut missed_pongs: u8 = 0;
        let mut last_pli_sent: Option<Instant> = None;
        let mut pending_incoming_offers: HashMap<u64, PendingIncomingFileOffer> = HashMap::new();
        let mut incoming_files: HashMap<u64, Download> = HashMap::new();
        let uploads = transfers::Uploads::new(tx_file_ev.clone(), tcp_tx.clone());
        let mut active_clipboard_uploads: Vec<tokio::task::JoinHandle<()>> = Vec::new();
        let mut policy_tick = tokio::time::interval(Duration::from_millis(150));
        policy_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut host_permissions = ClientSessionPermissions::default();
        let mut client_clipboard_enabled =
            client_clipboard_enabled && tx_session_perms.read().unwrap().allow_clipboard;
        let clipboard_configured = options.clipboard_enabled;
        let mut local_files = client_file_transfer_enabled;
        let mut host_files = tx_session_perms.read().unwrap().can_transfer_files();
        const FILES_DISABLED: &str = "file transfer disabled by client settings";
        const FILES_REVOKED: &str = "file transfer disabled by host permissions";
        let mut tcp_mux_reader = TcpMuxReader::new(tcp_rx);

        loop {
            tokio::select! {
                _ = tx_shutdown.changed() => break,
                _ = policy_tick.tick(), if local_policy.active() => {
                    if !local_policy.refresh() {
                        continue;
                    }
                    if local_policy.revoked {
                        break;
                    }
                    let perms = local_policy.cap(host_permissions);
                    client_clipboard_enabled = clipboard_configured && perms.allow_clipboard && !perms.view_only;
                    if !client_clipboard_enabled {
                        for h in active_clipboard_uploads.drain(..) {
                            h.abort();
                        }
                    }
                    *tx_session_perms.write().unwrap() = perms;
                    if host_files && !perms.can_transfer_files() {
                        uploads.suspend(&mut pending_incoming_offers, &mut incoming_files, FILES_REVOKED).await;
                    }
                    host_files = perms.can_transfer_files();
                }
                _ = udp_rtt_tick.tick() => {
                    // 500ms encrypted UDP data-path Ping (`[0x01, nonce_u64_be]`) for accurate
                    // media-path RTT completely independent of TCP control locks & HoL blocking.
                    // Until the first video frame arrives, also set PATH_MIGRATION and nudge TCP
                    // RequestIdr so startup UDP loss / static desktops recover automatically.
                    let awaiting_first = !tx_first_video.load(Ordering::Acquire);
                    let unonce = udp_ping_nonce;
                    udp_ping_nonce = udp_ping_nonce.wrapping_add(1).max(1);
                    let mut ping_body = [0u8; 9];
                    ping_body[0] = 0x01;
                    ping_body[1..9].copy_from_slice(&unonce.to_be_bytes());
                    let flags = if awaiting_first {
                        outer_flags::PATH_MIGRATION
                    } else {
                        0
                    };
                    let sealed = tx_cipher_ctrl.lock().unwrap().seal_packet(
                        UdpPacketType::EncryptedKeepalive,
                        flags,
                        &ping_body,
                    );
                    if let Ok((_, wire)) = sealed {
                        *tx_udp_rtt_pending.lock().unwrap() = Some((unonce, Instant::now()));
                        send_client_udp_datagram(&tx_udp_target, &wire).await;
                    }
                    if awaiting_first && session_epoch.elapsed() <= Duration::from_secs(10) {
                        let req = ControlEnvelope {
                            payload: Some(control_envelope::Payload::RequestIdr(
                                proto::RequestIdr {
                                    stream_id: 0,
                                    last_received_frame_id: 0,
                                    reason: "awaiting-first-frame".into(),
                                },
                            )),
                        };
                        let mut w = tcp_tx.lock().await;
                        let _ = write_tcp_mux_frame(
                            &mut *w,
                            &TcpMuxFrame::new(
                                ChannelId::ControlSignaling,
                                Bytes::from(req.encode_to_vec()),
                            ),
                        )
                        .await;
                    }
                }
                _ = keepalive_tick.tick() => {
                    // Older hosts stop waiting after 15 s without withdrawing the prompt.
                    pending_incoming_offers.retain(|id, offer| {
                        if offer.offered_at.elapsed() < FILE_OFFER_TIMEOUT { return true; }
                        transfers::download_failed(&tx_file_ev, *id, offer.filename.clone(), "file offer expired".into());
                        false
                    });
                    // A legacy sender can silently stop waiting while acceptance
                    // is in flight. Release its destination lock even if TCP stays up.
                    for id in transfers::expire_downloads(&mut incoming_files, &tx_file_ev) {
                        transfers::cancel(&tcp_tx, id, "download timed out").await;
                    }
                    if pending_ping.is_some() {
                        missed_pongs = missed_pongs.saturating_add(1);
                        if missed_pongs >= 3 {
                            warn!("Host keepalive timed out after 3 missed pongs (6s); closing dead TCP session");
                            break;
                        }
                    }
                    let nonce = ping_nonce;
                    ping_nonce += 1;
                    let env = ControlEnvelope {
                        payload: Some(control_envelope::Payload::Ping(proto::KeepalivePing {
                            nonce,
                            sent_at_us: session_epoch.elapsed().as_micros() as u64,
                        })),
                    };
                    let mut w = tcp_tx.lock().await;
                    // Capture timestamp AFTER acquiring `tcp_tx` so control-channel write contention
                    // never inflates TCP fallback RTT.
                    pending_ping = Some((nonce, Instant::now()));
                    if write_tcp_mux_frame(
                        &mut *w,
                        &TcpMuxFrame::new(
                            ChannelId::ControlSignaling,
                            Bytes::from(env.encode_to_vec()),
                        ),
                    )
                    .await
                    .is_err()
                    {
                        warn!("Host TCP control stream write failed during keepalive");
                        break;
                    }
                }
                Some(rep) = rx_tel_rx.recv() => {
                    let (rtt_us, decode_us, fps_x10, bitrate_kbps) = {
                        let mut t = tx_telemetry.write().unwrap();
                        t.packet_loss_percent = rep.packet_loss_ppm as f32 / 10_000.0;
                        (
                            (t.waterfall.network_rtt_ms.max(0.0) * 1000.0) as u32,
                            (t.waterfall.decode_ms.max(0.0) * 1000.0) as u32,
                            (t.fps.max(0.0) * 10.0) as u32,
                            (t.bitrate_mbps.max(0.0) * 1000.0) as u32,
                        )
                    };
                    let env = ControlEnvelope {
                        payload: Some(control_envelope::Payload::Telemetry(proto::TelemetrySnapshot {
                            timestamp_us: session_epoch.elapsed().as_micros() as u64,
                            rtt_us,
                            jitter_us: rep.jitter_us,
                            packet_loss_permille: (rep.packet_loss_ppm / 1000).min(1000),
                            fec_recovered_packets: rep.fec_recovered_packets,
                            capture_us: 0,
                            encode_us: 0,
                            decode_us,
                            render_fps_x10: fps_x10,
                            bitrate_kbps,
                            convert_us: 0,
                            is_software_encoder: false,
                            encoder_label: String::new(),
                            unrecovered_frames: rep.unrecovered_frames,
                        })),
                    };
                    let mut w = tcp_tx.lock().await;
                    if write_tcp_mux_frame(
                        &mut *w,
                        &TcpMuxFrame::new(
                            ChannelId::ControlSignaling,
                            Bytes::from(env.encode_to_vec()),
                        ),
                    )
                    .await
                    .is_err()
                    {
                        warn!("Host TCP control stream write failed during keepalive");
                        break;
                    }
                }
                Some((stream_id, reason)) = pli_rx.recv() => {
                    if last_pli_sent.is_some_and(|t| t.elapsed() < CLIENT_PLI_COOLDOWN) {
                        continue;
                    }
                    last_pli_sent = Some(Instant::now());
                    {
                        let mut t = tx_telemetry.write().unwrap();
                        t.pli_requests_sent = t.pli_requests_sent.saturating_add(1);
                    }
                    debug!(stream_id, %reason, "sending PLI/RequestIdr to host");
                    let env = ControlEnvelope {
                        payload: Some(control_envelope::Payload::RequestIdr(proto::RequestIdr {
                            stream_id: u32::from(stream_id),
                            last_received_frame_id: 0,
                            reason,
                        })),
                    };
                    let mut w = tcp_tx.lock().await;
                    if write_tcp_mux_frame(
                        &mut *w,
                        &TcpMuxFrame::new(
                            ChannelId::ControlSignaling,
                            Bytes::from(env.encode_to_vec()),
                        ),
                    )
                    .await
                    .is_err()
                    {
                        warn!("Host TCP control stream write failed during keepalive");
                        break;
                    }
                }
                frame_res = tcp_mux_reader.next_frame() => {
                    let Ok(tcp_frame) = frame_res else {
                        warn!("Host TCP control stream closed");
                        break;
                    };
                    if let Ok(env) = ControlEnvelope::decode(tcp_frame.payload.as_ref()) {
                        match (tcp_frame.channel, env.payload) {
                            (
                                ChannelId::ControlSignaling,
                                Some(control_envelope::Payload::Pong(pong)),
                            ) => {
                                if let Some((nonce, sent_at)) = pending_ping
                                    && pong.nonce == nonce
                                {
                                    pending_ping = None;
                                    missed_pongs = 0;
                                    // Use TCP Pong RTT only as fallback when talking to legacy Hosts
                                    // that do not echo encrypted UDP keepalive pings.
                                    let udp_recent = tx_last_udp_pong_at
                                        .lock()
                                        .unwrap()
                                        .is_some_and(|t| t.elapsed() < Duration::from_secs(3));
                                    if !udp_recent {
                                        let rtt_ms = sent_at.elapsed().as_secs_f32() * 1000.0;
                                        tx_telemetry
                                            .write()
                                            .unwrap()
                                            .update_rtt_ewma(rtt_ms, RttSource::TcpFallback);
                                    }
                                }
                            }
                            (
                                ChannelId::ControlSignaling,
                                Some(control_envelope::Payload::Telemetry(snap)),
                            ) => {
                                let mut t = tx_telemetry.write().unwrap();
                                t.waterfall.capture_ms = snap.capture_us as f32 / 1000.0;
                                t.waterfall.convert_ms = snap.convert_us as f32 / 1000.0;
                                t.waterfall.encode_ms = snap.encode_us as f32 / 1000.0;
                                t.waterfall.is_software_encoder = snap.is_software_encoder;
                            }
                            (
                                ChannelId::Clipboard,
                                Some(control_envelope::Payload::ClipboardOffer(offer_proto)),
                            ) => {
                                // Enforce client clipboard policy & direction on incoming Host offers (R2-M5).
                                if client_clipboard_enabled
                                    && client_clipboard_direction != ClipboardDirection::ClientToHost
                                    && offer_proto.sha256_hash.len() == 32
                                {
                                    let mut sha = [0u8; 32];
                                    sha.copy_from_slice(&offer_proto.sha256_hash);
                                    let meta = ClipboardOfferMeta {
                                        offer_id: offer_proto.offer_id,
                                        sha256_hash: sha,
                                        formats: offer_proto
                                            .formats
                                            .into_iter()
                                            .map(|f| ClipboardFormatMeta {
                                                mime_type: f.mime_type,
                                                byte_len: f.byte_len,
                                            })
                                            .collect(),
                                    };
                                    let accepted = tx_clip_engine
                                        .lock()
                                        .unwrap()
                                        .on_remote_offer(Instant::now(), meta.clone());
                                    if accepted {
                                        let _ = tx_clip_ev
                                            .try_send(ClientClipboardEvent::RemoteOffer(meta));
                                    }
                                }
                            }
                            (
                                ChannelId::Clipboard,
                                Some(control_envelope::Payload::ClipboardFetchRequest(req)),
                            ) => {
                                // Enforce client clipboard policy & direction before exposing local clipboard (R2-M5).
                                if !client_clipboard_enabled
                                    || client_clipboard_direction == ClipboardDirection::HostToClient
                                {
                                    let cancel = ControlEnvelope {
                                        payload: Some(
                                            control_envelope::Payload::ClipboardFetchCancel(
                                                proto::ClipboardFetchCancel {
                                                    offer_id: req.offer_id,
                                                    reason: "client clipboard upload disabled by policy"
                                                        .into(),
                                                },
                                            ),
                                        ),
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
                                } else {
                                    let _ = tx_clip_ev.try_send(
                                        ClientClipboardEvent::RemoteFetchRequest {
                                            offer_id: req.offer_id,
                                            mime_type: req.mime_type,
                                            max_bytes: req
                                                .max_bytes
                                                .min(client_clipboard_max_bytes as u64),
                                        },
                                    );
                                }
                            }
                            (
                                ChannelId::Clipboard,
                                Some(control_envelope::Payload::ClipboardFetchChunk(chunk)),
                            ) => {
                                if !client_clipboard_enabled
                                    || client_clipboard_direction == ClipboardDirection::ClientToHost
                                {
                                    continue;
                                }
                                let res = tx_clip_engine.lock().unwrap().ingest_lazy_chunk(
                                    chunk.offer_id,
                                    &chunk.mime_type,
                                    chunk.offset,
                                    chunk.total_bytes,
                                    &chunk.data,
                                    chunk.is_last,
                                );
                                match res {
                                    Ok(Some(data)) => {
                                        let _ = tx_clip_ev.try_send(
                                            ClientClipboardEvent::RemoteFetchCompleted {
                                                offer_id: chunk.offer_id,
                                                mime_type: chunk.mime_type,
                                                data,
                                            },
                                        );
                                    }
                                    Ok(None) => {}
                                    Err(reason) => {
                                        let _ = tx_clip_ev.try_send(
                                            ClientClipboardEvent::RemoteFetchCancelled {
                                                offer_id: chunk.offer_id,
                                                reason,
                                            },
                                        );
                                    }
                                }
                            }
                            (
                                ChannelId::Clipboard,
                                Some(control_envelope::Payload::ClipboardFetchCancel(cancel)),
                            ) => {
                                let _ = tx_clip_ev.try_send(
                                    ClientClipboardEvent::RemoteFetchCancelled {
                                        offer_id: cancel.offer_id,
                                        reason: cancel.reason,
                                    },
                                );
                            }
                            (
                                ChannelId::ControlSignaling,
                                Some(control_envelope::Payload::RemotePowerResult(res)),
                            ) => {
                                let _ = tx_power_ev.try_send(ClientPowerResult {
                                    action: "remote_power".into(),
                                    accepted: res.accepted,
                                    detail: res.message,
                                });
                            }
                            (
                                ChannelId::ControlSignaling,
                                Some(control_envelope::Payload::SessionPermissions(upd)),
                            ) => {
                                let perms = ClientSessionPermissions {
                                    allow_keyboard_mouse: upd.allow_keyboard_mouse,
                                    allow_gamepad: upd.allow_gamepad,
                                    allow_clipboard: upd.allow_clipboard,
                                    allow_file_transfer: upd.allow_file_transfer,
                                    allow_remote_power: upd.allow_remote_power,
                                    view_only: upd.view_only,
                                };
                                host_permissions = perms;
                                let perms = local_policy.cap(perms);
                                client_clipboard_enabled = clipboard_configured
                                    && perms.allow_clipboard
                                    && !perms.view_only;
                                if !client_clipboard_enabled {
                                    for h in active_clipboard_uploads.drain(..) {
                                        h.abort();
                                    }
                                }
                                host_files = perms.can_transfer_files();
                                *tx_session_perms.write().unwrap() = perms;
                                if !host_files {
                                    uploads
                                        .suspend(
                                            &mut pending_incoming_offers,
                                            &mut incoming_files,
                                            FILES_REVOKED,
                                        )
                                        .await;
                                }
                            }
                            (
                                ChannelId::ControlSignaling,
                                Some(control_envelope::Payload::PrivacyModeResponse(pr)),
                            ) => {
                                *tx_privacy_status.write().unwrap() = ClientPrivacyStatus {
                                    black_screen: pr.black_screen,
                                    lock_physical_input: pr.lock_physical_input,
                                    supported: pr.supported,
                                    detail: pr.detail,
                                };
                            }
                            (
                                ChannelId::ControlSignaling,
                                Some(control_envelope::Payload::LinkProfileUpdate(upd)),
                            ) => {
                                let kind = proto::LinkProfileKind::try_from(upd.profile)
                                    .unwrap_or(proto::LinkProfileKind::LanDirect);
                                let reg_opt =
                                    (!upd.derp_region.is_empty()).then_some(upd.derp_region.clone());
                                let mut prof = match kind {
                                    proto::LinkProfileKind::LanDirect => LinkProfile::lan_direct(),
                                    proto::LinkProfileKind::TailscaleP2p => {
                                        LinkProfile::tailscale_p2p()
                                    }
                                    proto::LinkProfileKind::RelayP2p => LinkProfile::relay_p2p(),
                                    proto::LinkProfileKind::TailscaleDerp => {
                                        LinkProfile::tailscale_derp(reg_opt)
                                    }
                                    proto::LinkProfileKind::RelayTunnel => {
                                        LinkProfile::relay_tunnel(reg_opt)
                                    }
                                    proto::LinkProfileKind::Unspecified => {
                                        LinkProfile::tailscale_p2p()
                                    }
                                };
                                if upd.max_udp_payload_bytes >= 1000 {
                                    let clamped = (upd.max_udp_payload_bytes as usize)
                                        .min(prof.max_udp_payload_bytes);
                                    prof.set_max_udp_payload_bytes(clamped);
                                }
                                if upd.recommended_bitrate_kbps > 0 {
                                    prof.limit_bitrate_kbps(upd.recommended_bitrate_kbps);
                                }
                                prof.base_fec_ratio_permille = upd.fec_ratio_permille.min(500) as u16;
                                prof.max_fec_ratio_permille = prof.max_fec_ratio_permille.max(prof.base_fec_ratio_permille);
                                if upd.mouse_coalesce_us >= 250 {
                                    prof.mouse_coalesce_us = upd.mouse_coalesce_us;
                                }
                                *tx_active_profile.write().unwrap() = prof.clone();
                                {
                                    let mut video = tx_active_video_cfg.write().unwrap();
                                    video.target_bitrate_kbps = video.target_bitrate_kbps.min(prof.max_bitrate_kbps);
                                }
                                tx_cipher_ctrl.lock().unwrap().update_link_profile(&prof);
                                let _ = tx_link_profile_tx.send(prof.clone());
                                {
                                    let mut tel = tx_telemetry.write().unwrap();
                                    tel.link_kind = prof.kind;
                                    tel.max_udp_payload_bytes = prof.max_udp_payload_bytes;
                                    tel.derp_region = prof.derp_region.clone();
                                }
                                info!(
                                    new_profile = ?prof.kind,
                                    mtu = prof.max_udp_payload_bytes,
                                    coalesce_us = prof.mouse_coalesce_us,
                                    "Applied live LinkProfileUpdate from Host"
                                );
                            }
                            (
                                ChannelId::ControlSignaling,
                                Some(control_envelope::Payload::PathMigrationAck(ack)),
                            ) => {
                                info!(
                                    migration_id = ack.migration_id,
                                    accepted = ack.accepted,
                                    reason = %ack.reason,
                                    "Received Host PathMigrationAck"
                                );
                            }
                            (
                                ChannelId::VirtualDisplay | ChannelId::ControlSignaling,
                                Some(control_envelope::Payload::VirtualDisplayResponse(vdr)),
                            ) => {
                                let mut slot = tcp_virtual_display_id.write().unwrap();
                                if vdr.created {
                                    *slot = Some(vdr.display_id);
                                    info!(
                                        display_id = vdr.display_id,
                                        width = vdr.width,
                                        height = vdr.height,
                                        "Host created dynamic virtual display"
                                    );
                                } else if *slot == Some(vdr.display_id) {
                                    *slot = None;
                                    info!(
                                        display_id = vdr.display_id,
                                        "Host destroyed dynamic virtual display"
                                    );
                                }
                            }
                            (
                                ChannelId::ControlSignaling,
                                Some(control_envelope::Payload::ChatMessage(chat)),
                            ) => {
                                let _ = tx_chat_ev.try_send(ClientChatMessage {
                                    message_id: chat.message_id,
                                    sender_name: chat.sender_name,
                                    from_host: chat.from_host,
                                    text: chat.text,
                                    timestamp_unix: chat.timestamp_unix,
                                });
                            }
                            (
                                ChannelId::ControlSignaling,
                                Some(control_envelope::Payload::AnnotationEvent(ann)),
                            ) => {
                                let action = match proto::AnnotationAction::try_from(ann.action) {
                                    Ok(proto::AnnotationAction::Stroke) => {
                                        ClientAnnotationAction::Stroke
                                    }
                                    Ok(proto::AnnotationAction::Laser) => {
                                        ClientAnnotationAction::Laser
                                    }
                                    Ok(proto::AnnotationAction::Undo) => {
                                        ClientAnnotationAction::Undo
                                    }
                                    Ok(proto::AnnotationAction::Clear) => {
                                        ClientAnnotationAction::Clear
                                    }
                                    _ => ClientAnnotationAction::Unspecified,
                                };
                                let _ = tx_ann_ev.try_send(ClientAnnotationEvent {
                                    stroke_id: ann.stroke_id,
                                    action,
                                    display_id: ann.display_id,
                                    color_argb: ann.color_argb,
                                    stroke_width: ann.stroke_width,
                                    points: ann.points.into_iter().map(|p| (p.x, p.y)).collect(),
                                    from_host: ann.from_host,
                                });
                            }
                            (
                                ChannelId::FileTransfer,
                                Some(control_envelope::Payload::FileOffer(offer)),
                            ) => {
                                let mut reject_reason: Option<String> = None;
                                if !local_files || !host_files {
                                    reject_reason = Some(if local_files { FILES_REVOKED } else { FILES_DISABLED }.into());
                                } else if offer.sha256.len() != 32 {
                                    reject_reason = Some("invalid SHA-256 length in file offer".into());
                                } else if offer.total_bytes > client_file_max_bytes {
                                    reject_reason = Some(format!(
                                        "file size {} exceeds client limit {} bytes",
                                        offer.total_bytes, client_file_max_bytes
                                    ));
                                } else if incoming_files.contains_key(&offer.transfer_id)
                                    || pending_incoming_offers.contains_key(&offer.transfer_id)
                                {
                                    reject_reason = Some("duplicate transfer_id".into());
                                } else if incoming_files.len() >= MAX_CONCURRENT_INCOMING_FILES {
                                    reject_reason = Some("too many concurrent file transfers".into());
                                }

                                if let Some(reason) = reject_reason {
                                    if !incoming_files.contains_key(&offer.transfer_id)
                                        && !pending_incoming_offers.contains_key(&offer.transfer_id) {
                                        transfers::download_failed(&tx_file_ev, offer.transfer_id,
                                            offer.filename.clone(), reason.clone());
                                    }
                                    let ack = ControlEnvelope {
                                        payload: Some(control_envelope::Payload::FileAccept(
                                            proto::FileTransferAccept {
                                                transfer_id: offer.transfer_id,
                                                accepted: false,
                                                reason,
                                                rate_limit_mbps: client_file_rate_limit,
                                                accepted_resume_offset: 0,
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
                                } else {
                                    let mut expected_sha = [0u8; 32];
                                    expected_sha.copy_from_slice(&offer.sha256);

                                    if client_file_receive_mode == FileReceiveMode::Prompt {
                                        if pending_incoming_offers.len() >= MAX_PENDING_INCOMING_FILE_OFFERS {
                                            let ack = ControlEnvelope {
                                                payload: Some(control_envelope::Payload::FileAccept(
                                                    proto::FileTransferAccept {
                                                        transfer_id: offer.transfer_id,
                                                        accepted: false,
                                                        reason: "too many pending file prompts".into(),
                                                        rate_limit_mbps: client_file_rate_limit,
                                                        accepted_resume_offset: 0,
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
                                        } else {
                                            let tid = offer.transfer_id;
                                            let fname = offer.filename.clone();
                                            let total = offer.total_bytes;
                                            pending_incoming_offers.insert(
                                                tid,
                                                PendingIncomingFileOffer {
                                                    offered_at: Instant::now(),
                                                    filename: fname.clone(),
                                                    total_bytes: total,
                                                    expected_sha256: expected_sha,
                                                    relative_dir: offer.relative_dir.clone(),
                                                },
                                            );
                                            let _ = tx_file_ev.try_send(
                                                ClientFileTransferEvent::PendingOffer {
                                                    transfer_id: tid,
                                                    filename: fname,
                                                    total_bytes: total,
                                                },
                                            );
                                        }
                                    } else {
                                        // AutoSave mode: create resumable `.part` receiver off Tokio worker
                                        let save_dir = client_file_save_dir_task.read().unwrap().clone();
                                        let fname = offer.filename.clone();
                                        let rel_dir = offer.relative_dir.clone();
                                        let tid = offer.transfer_id;
                                        let total = offer.total_bytes;
                                        let req_resume = offer.resume_offset;
                                        let created = tokio::task::spawn_blocking(move || {
                                            IncomingFileReceiver::create_resumable(
                                                tid,
                                                &save_dir,
                                                (!rel_dir.is_empty()).then_some(rel_dir.as_str()),
                                                &fname,
                                                total,
                                                expected_sha,
                                                client_file_max_bytes,
                                                req_resume,
                                            )
                                        })
                                        .await
                                        .unwrap_or_else(|e| Err(format!("receiver task panicked: {e}")));
                                        let (accepted, reason, acc_off) = match created {
                                            Ok((recv, off)) => {
                                                incoming_files.insert(
                                                    tid,
                                                    Download::new(offer.filename.clone(), recv),
                                                );
                                                let _ = tx_file_ev.try_send(
                                                    ClientFileTransferEvent::Started {
                                                        transfer_id: tid,
                                                        direction: "download".into(),
                                                        filename: offer.filename.clone(),
                                                        total_bytes: total,
                                                    },
                                                );
                                                (true, String::new(), off)
                                            }
                                            Err(e) => (false, e, 0),
                                        };
                                        if !accepted {
                                            transfers::download_failed(&tx_file_ev, tid, offer.filename, reason.clone());
                                        }
                                        let ack = ControlEnvelope {
                                            payload: Some(control_envelope::Payload::FileAccept(
                                                proto::FileTransferAccept {
                                                    transfer_id: tid,
                                                    accepted,
                                                    reason,
                                                    rate_limit_mbps: client_file_rate_limit,
                                                    accepted_resume_offset: acc_off,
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
                                }
                            }
                            (
                                ChannelId::FileTransfer,
                                Some(control_envelope::Payload::FileAccept(accept)),
                            ) => {
                                uploads.accept(accept);
                            }
                            (
                                ChannelId::FileTransfer,
                                Some(control_envelope::Payload::FileChunk(chunk)),
                            ) => {
                                let tid = chunk.transfer_id;
                                let mut err_msg: Option<(String, String)> = None;
                                if let Some(download) = incoming_files.get_mut(&tid) {
                                    download.last_activity = Instant::now();
                                    let fname = download.filename.clone();
                                    let recv_arc = download.receiver.clone();
                                    let data = chunk.data;
                                    let offset = chunk.offset;
                                    let write_res = tokio::task::spawn_blocking(move || {
                                        let mut r = recv_arc.lock().unwrap();
                                        r.write_chunk(offset, &data)?;
                                        Ok::<(u64, u64), String>((
                                            r.received_bytes(),
                                            r.expected_bytes(),
                                        ))
                                    })
                                    .await
                                    .unwrap_or_else(|e| Err(format!("chunk task panicked: {e}")));
                                    match write_res {
                                        Ok((received, expected)) => {
                                            transfers::progress(&tx_file_ev,
                                                ClientFileTransferEvent::Progress {
                                                    transfer_id: tid,
                                                    direction: "download".into(),
                                                    filename: fname,
                                                    transferred_bytes: received,
                                                    total_bytes: expected,
                                                },
                                            );
                                        }
                                        Err(e) => {
                                            err_msg = Some((fname, e));
                                        }
                                    }
                                }
                                if let Some((fname, e)) = err_msg {
                                    incoming_files.remove(&tid);
                                    let _ = tx_file_ev.try_send(ClientFileTransferEvent::Failed {
                                        transfer_id: tid,
                                        direction: "download".into(),
                                        filename: fname,
                                        reason: e.clone(),
                                    });
                                    let done = ControlEnvelope {
                                        payload: Some(control_envelope::Payload::FileComplete(
                                            proto::FileTransferComplete {
                                                transfer_id: tid,
                                                verified: false,
                                                saved_path: String::new(),
                                                error: e,
                                            },
                                        )),
                                    };
                                    let mut w = tcp_tx.lock().await;
                                    let _ = write_tcp_mux_frame(
                                        &mut *w,
                                        &TcpMuxFrame::new(
                                            ChannelId::FileTransfer,
                                            Bytes::from(done.encode_to_vec()),
                                        ),
                                    )
                                    .await;
                                } else if chunk.is_last
                                    && let Some(Download { filename: fname, receiver: recv_arc, .. }) = incoming_files.remove(&tid)
                                {
                                    let fin_file_ev = tx_file_ev.clone();
                                    let fin_tcp_tx = tcp_tx.clone();
                                    tokio::spawn(async move {
                                        let fin_res = tokio::task::spawn_blocking(move || {
                                            let recv = Arc::try_unwrap(recv_arc)
                                                .map_err(|_| {
                                                    "incoming file receiver still in use".to_owned()
                                                })?
                                                .into_inner()
                                                .map_err(|_| {
                                                    "incoming file lock poisoned".to_owned()
                                                })?;
                                            recv.finish_with_digest()
                                        })
                                        .await
                                        .unwrap_or_else(|e| {
                                            Err(format!("finish task panicked: {e}"))
                                        });
                                        let (verified, saved_path, error) = match fin_res {
                                            Ok((final_path, digest)) => {
                                                let saved = final_path.to_string_lossy().into_owned();
                                                let _ = fin_file_ev.try_send(ClientFileTransferEvent::Completed {
                                                    transfer_id: tid,
                                                    direction: "download".into(),
                                                    filename: fname,
                                                    saved_path: saved.clone(),
                                                    sha256_hex: digest.iter().map(|b| format!("{b:02x}")).collect(),
                                                });
                                                (true, saved, String::new())
                                            }
                                            Err(e) => {
                                                transfers::download_failed(&fin_file_ev, tid, fname, e.clone());
                                                (false, String::new(), e)
                                            }
                                        };
                                        let done = ControlEnvelope {
                                            payload: Some(control_envelope::Payload::FileComplete(
                                                proto::FileTransferComplete { transfer_id: tid, verified, saved_path, error },
                                            )),
                                        };
                                        let mut w = fin_tcp_tx.lock().await;
                                        let _ = write_tcp_mux_frame(
                                            &mut *w,
                                            &TcpMuxFrame::new(ChannelId::FileTransfer, Bytes::from(done.encode_to_vec())),
                                        ).await;
                                    });
                                }
                            }
                            (
                                ChannelId::FileTransfer,
                                Some(control_envelope::Payload::FileComplete(comp)),
                            ) => {
                                uploads.complete(comp);
                            }
                            (
                                ChannelId::FileTransfer,
                                Some(control_envelope::Payload::FileCancel(cancel)),
                            ) => {
                                let id = cancel.transfer_id;
                                if let Some(offer) = pending_incoming_offers.remove(&id) {
                                    transfers::download_failed(&tx_file_ev, id, offer.filename, cancel.reason);
                                } else if let Some(Download { filename: name, receiver: recv, .. }) = incoming_files.remove(&id) {
                                    recv.lock().unwrap().discard_part();
                                    transfers::download_failed(&tx_file_ev, id, name, cancel.reason);
                                } else {
                                    uploads.fail(id, &cancel.reason, false);
                                }
                            }
                            (
                                ChannelId::FileTransfer,
                                Some(control_envelope::Payload::FileBrowserResponse(resp)),
                            ) => {
                                let op = proto::FileBrowserOp::try_from(resp.op).unwrap_or_default().into();
                                let _ = tx_fb_ev.try_send(ClientFileBrowserResponse {
                                    request_id: resp.request_id,
                                    op,
                                    ok: resp.ok,
                                    current_path: resp.current_path,
                                    root_label: resp.root_label,
                                    error: resp.error,
                                    entries: resp
                                        .entries
                                        .into_iter()
                                        .map(|e| ClientFileBrowserEntry {
                                            name: e.name,
                                            rel_path: e.rel_path,
                                            is_dir: e.is_dir,
                                            size_bytes: e.size_bytes,
                                            modified_unix_secs: e.modified_unix_secs,
                                        })
                                        .collect(),
                                });
                            }
                            (
                                ChannelId::ControlSignaling,
                                Some(control_envelope::Payload::SessionTerminated(term)),
                            ) => {
                                let reason_enum = proto::DisconnectReason::try_from(term.reason)
                                    .unwrap_or(proto::DisconnectReason::Unspecified);
                                let info = ClientDisconnectReason {
                                    code: disconnect_reason_code(reason_enum).to_owned(),
                                    detail: term.detail,
                                    allow_reconnect: term.allow_reconnect,
                                };
                                info!(
                                    code = %info.code,
                                    allow_reconnect = info.allow_reconnect,
                                    detail = %info.detail,
                                    "Received graceful SessionTerminated from Host"
                                );
                                *tx_disconnect_reason.write().unwrap() = Some(info);
                                break;
                            }
                            (
                                ChannelId::ControlSignaling,
                                Some(control_envelope::Payload::ControlState(st)),
                            ) => {
                                let role = match proto::ControlRole::try_from(st.your_role) {
                                    Ok(proto::ControlRole::Observer) => ClientControlRole::Observer,
                                    _ => ClientControlRole::Controller,
                                };
                                *tx_control_state.write().unwrap() = ClientControlState {
                                    controller_session_id: st.controller_session_id,
                                    controller_name: st.controller_name,
                                    your_role: role,
                                    connected_clients: st.connected_clients,
                                    observer_count: st.observer_count,
                                    handoff_available: st.handoff_available,
                                    pending_handoff_request_id: st.pending_handoff_request_id,
                                    pending_requester_name: st.pending_requester_name,
                                };
                            }
                            (
                                ChannelId::ControlSignaling,
                                Some(control_envelope::Payload::ControlHandoffRequest(req)),
                            ) => {
                                let _ = control_handoff_tx.try_send(
                                    ClientControlHandoffEvent::IncomingRequest {
                                        request_id: req.request_id,
                                        requester_session_id: req.requester_session_id,
                                        requester_name: req.requester_name,
                                        reason: req.reason,
                                        timeout_secs: req.timeout_secs.max(5),
                                    },
                                );
                            }
                            (
                                ChannelId::ControlSignaling,
                                Some(control_envelope::Payload::ControlHandoffResult(res)),
                            ) => {
                                let _ = control_handoff_tx.try_send(
                                    ClientControlHandoffEvent::Result {
                                        request_id: res.request_id,
                                        approved: res.approved,
                                        new_controller_session_id: res.new_controller_session_id,
                                        new_controller_name: res.new_controller_name,
                                        reason: res.reason,
                                    },
                                );
                            }
                            (
                                ChannelId::ControlSignaling,
                                Some(control_envelope::Payload::ActiveStreamConfig(upd)),
                            ) => {
                                if let Some(v) = upd.video {
                                    let cfg = StreamVideoConfig {
                                        display_id: v.display_id,
                                        width: v.width.clamp(320, 7680),
                                        height: v.height.clamp(240, 4320),
                                        fps: v.fps.clamp(15, 360),
                                        codec: codec_from_proto(v.codec),
                                        chroma: match proto::ChromaSubsampling::try_from(v.chroma) {
                                            Ok(proto::ChromaSubsampling::Yuv444) => {
                                                ChromaSubsampling::Yuv444
                                            }
                                            _ => ChromaSubsampling::Yuv420,
                                        },
                                        color_space: match proto::ColorSpace::try_from(v.color_space) {
                                            Ok(proto::ColorSpace::Bt2020Hdr10) => {
                                                ColorSpace::Bt2020Hdr10
                                            }
                                            _ => ColorSpace::Bt709Sdr,
                                        },
                                        target_bitrate_kbps: v.target_bitrate_kbps,
                                        intra_refresh: v.intra_refresh,
                                        static_frame_downclock: v.static_frame_downclock,
                                        constant_fps: v.constant_fps,
                                    };
                                    *tx_active_video_cfg.write().unwrap() = cfg.clone();
                                    let _ = active_stream_config_tx.try_send(cfg);
                                }
                                if let Some(a) = upd.audio {
                                    let layout = match proto::AudioChannelLayout::try_from(a.layout) {
                                        Ok(proto::AudioChannelLayout::Surround51) => {
                                            AudioChannelLayout::Surround51
                                        }
                                        Ok(proto::AudioChannelLayout::Surround71) => {
                                            AudioChannelLayout::Surround71
                                        }
                                        _ => AudioChannelLayout::Stereo20,
                                    };
                                    let frame_ms = (a.frame_duration_ms as u16).clamp(5, 20);
                                    let prev = *tx_active_audio_layout.read().unwrap();
                                    if prev != layout {
                                        *tx_active_audio_layout.write().unwrap() = layout;
                                        let _ = tx_audio_reconfig.send((layout, frame_ms));
                                    }
                                }
                            }
                            (
                                ChannelId::ControlSignaling,
                                Some(control_envelope::Payload::CursorCaptureState(cs)),
                            ) => {
                                let st = ClientCursorCaptureState {
                                    pointer_locked_or_hidden: cs.pointer_locked_or_hidden,
                                    cursor_visible: cs.cursor_visible,
                                    cursor_confined: cs.cursor_confined,
                                };
                                *tx_cursor_capture_state.write().unwrap() = st;
                                let _ = cursor_capture_tx.try_send(st);
                            }
                            _ => {}
                        }
                    }
                }
                Some(cmd) = cmd_rx.recv() => {
                    if !client_clipboard_enabled && matches!(cmd,ClientCommand::ClipboardOffer(_)|ClientCommand::ClipboardFetchRequest{..}|ClientCommand::ClipboardSendLazyData{..}) {continue;}
                    match cmd {
                        ClientCommand::RelativeMouse { .. }
                        | ClientCommand::AbsoluteMouse { .. }
                        | ClientCommand::MouseScroll { .. }
                        | ClientCommand::Discrete(_)
                        | ClientCommand::GamepadAnalog { .. }
                        | ClientCommand::GamepadImu { .. }
                        | ClientCommand::VoiceOpusDatagram(_)
                        | ClientCommand::CameraUplinkDatagram(_) => {
                            // Handled directly on the dedicated high-priority P0 UDP task.
                        }
                        ClientCommand::RespondIncomingFileOffer {
                            transfer_id,
                            accept,
                        } => {
                            if let Some(offer) = pending_incoming_offers.remove(&transfer_id) {
                                let (accepted, reason, acc_off) = if offer.offered_at.elapsed() >= FILE_OFFER_TIMEOUT {
                                    (false, "file offer expired".to_owned(), 0)
                                } else if !accept {
                                    (false, "declined by user".to_owned(), 0)
                                } else if incoming_files.len() >= MAX_CONCURRENT_INCOMING_FILES {
                                    (false, "too many concurrent file transfers".to_owned(), 0)
                                } else {
                                    let save_dir = client_file_save_dir_task.read().unwrap().clone();
                                    let fname = offer.filename.clone();
                                    let rel_dir = offer.relative_dir.clone();
                                    let total = offer.total_bytes;
                                    let sha = offer.expected_sha256;
                                    let created = tokio::task::spawn_blocking(move || {
                                        IncomingFileReceiver::create_resumable(
                                            transfer_id,
                                            &save_dir,
                                            (!rel_dir.is_empty()).then_some(rel_dir.as_str()),
                                            &fname,
                                            total,
                                            sha,
                                            client_file_max_bytes,
                                            0,
                                        )
                                    })
                                    .await
                                    .unwrap_or_else(|e| Err(format!("receiver task panicked: {e}")));
                                    match created {
                                        Ok((recv, off)) => {
                                            incoming_files.insert(
                                                transfer_id,
                                                Download::new(offer.filename.clone(), recv),
                                            );
                                            let _ = tx_file_ev.try_send(
                                                ClientFileTransferEvent::Started {
                                                    transfer_id,
                                                    direction: "download".into(),
                                                    filename: offer.filename.clone(),
                                                    total_bytes: total,
                                                },
                                            );
                                            (true, String::new(), off)
                                        }
                                        Err(e) => (false, e, 0),
                                    }
                                };
                                if !accepted {
                                    transfers::download_failed(&tx_file_ev, transfer_id, offer.filename, reason.clone());
                                }
                                let ack = ControlEnvelope {
                                    payload: Some(control_envelope::Payload::FileAccept(
                                        proto::FileTransferAccept {
                                            transfer_id,
                                            accepted,
                                            reason,
                                            rate_limit_mbps: client_file_rate_limit,
                                            accepted_resume_offset: acc_off,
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
                        }
                        ClientCommand::FileBrowser {
                            request_id,
                            op,
                            path,
                        } => {
                            if !local_files || !host_files {
                                let _ = tx_fb_ev.try_send(ClientFileBrowserResponse {
                                    request_id,
                                    op: op.into(),
                                    ok: false,
                                    error: if local_files { FILES_REVOKED } else { FILES_DISABLED }.into(),
                                    root_label: String::new(),
                                    current_path: String::new(),
                                    entries: Vec::new(),
                                });
                                continue;
                            }
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::FileBrowserRequest(
                                    proto::FileBrowserRequest {
                                        request_id,
                                        op: op as i32,
                                        path,
                                    },
                                )),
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
                        ClientCommand::GamepadLifecycle {
                            slot,
                            attached,
                            kind,
                        } => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::GamepadLifecycle(
                                    proto::GamepadLifecycle {
                                        slot: u32::from(slot),
                                        attached,
                                        kind: match kind {
                                            GamepadKind::DualSense => {
                                                proto::GamepadKindProto::GamepadKindDualsense as i32
                                            }
                                            GamepadKind::SwitchPro => {
                                                proto::GamepadKindProto::GamepadKindSwitchPro as i32
                                            }
                                            GamepadKind::Xbox360 => {
                                                proto::GamepadKindProto::GamepadKindXbox360 as i32
                                            }
                                        },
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
                        ClientCommand::AsrTextInject {
                            sequence,
                            utf8_text,
                            commit_final,
                        } => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::AsrTextInject(
                                    proto::AsrTextInject {
                                        sequence,
                                        utf8_text,
                                        commit_final,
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
                        ClientCommand::ClipboardOffer(offer) => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::ClipboardOffer(
                                    proto::ClipboardOffer {
                                        offer_id: offer.offer_id,
                                        sha256_hash: Bytes::copy_from_slice(&offer.sha256_hash),
                                        formats: offer
                                            .formats
                                            .into_iter()
                                            .map(|f| proto::ClipboardMimeMeta {
                                                mime_type: f.mime_type,
                                                byte_len: f.byte_len,
                                            })
                                            .collect(),
                                    },
                                )),
                            };
                            let mut w = tcp_tx.lock().await;
                            let _ = write_tcp_mux_frame(
                                &mut *w,
                                &TcpMuxFrame::new(
                                    ChannelId::Clipboard,
                                    Bytes::from(env.encode_to_vec()),
                                ),
                            )
                            .await;
                        }
                        ClientCommand::ClipboardFetchRequest {
                            offer_id,
                            mime_type,
                            max_bytes,
                        } => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::ClipboardFetchRequest(
                                    proto::ClipboardFetchRequest {
                                        offer_id,
                                        mime_type,
                                        max_bytes,
                                    },
                                )),
                            };
                            let mut w = tcp_tx.lock().await;
                            let _ = write_tcp_mux_frame(
                                &mut *w,
                                &TcpMuxFrame::new(
                                    ChannelId::Clipboard,
                                    Bytes::from(env.encode_to_vec()),
                                ),
                            )
                            .await;
                        }
                        ClientCommand::ClipboardSendLazyData {
                            offer_id,
                            mime_type,
                            data,
                        } => {
                            let live_permissions = tx_session_perms.clone();
                            let mut live_shutdown = tx_shutdown.clone();
                            // Offload rate-limited (<= 2 MiB/s) chunked transfer so control/input never stalls!
                            let tx_clone = tcp_tx.clone();
                            let (max_chunk, max_bps) = {
                                let eng = tx_clip_engine.lock().unwrap();
                                (eng.max_chunk_bytes(), eng.max_transfer_bytes_per_sec())
                            };
                            active_clipboard_uploads.retain(|h| !h.is_finished());
                            let upload_handle = tokio::spawn(async move {
                                let total_bytes = data.len() as u64;
                                let slicer = ClipboardSyncEngine::with_params(
                                    Duration::from_millis(500),
                                    max_chunk,
                                    max_bps,
                                );
                                for (offset, chunk_data, is_last) in
                                    slicer.slice_for_lazy_send(&data)
                                {
                                    let perms = *live_permissions.read().unwrap();
                                    if *live_shutdown.borrow()
                                        || !perms.allow_clipboard
                                        || perms.view_only
                                    {
                                        break;
                                    }
                                    let chunk_len = chunk_data.len();
                                    let env = ControlEnvelope {
                                        payload: Some(
                                            control_envelope::Payload::ClipboardFetchChunk(
                                                proto::ClipboardFetchChunk {
                                                    offer_id,
                                                    mime_type: mime_type.clone(),
                                                    offset,
                                                    total_bytes,
                                                    data: chunk_data,
                                                    is_last,
                                                },
                                            ),
                                        ),
                                    };
                                    {
                                        let mut w = tx_clone.lock().await;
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
                                            _ = tokio::time::sleep(pace) => {}
                                        }
                                    }
                                }
                            });
                            active_clipboard_uploads.push(upload_handle);
                        }
                        ClientCommand::CreateVirtualDisplay {
                            width,
                            height,
                            refresh_mhz,
                            hdr,
                        } => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::VirtualDisplay(
                                    proto::VirtualDisplayCommand {
                                        command: Some(
                                            proto::virtual_display_command::Command::Create(
                                                proto::CreateVirtualDisplay {
                                                    width,
                                                    height,
                                                    refresh_mhz,
                                                    hdr,
                                                },
                                            ),
                                        ),
                                    },
                                )),
                            };
                            let mut w = tcp_tx.lock().await;
                            let _ = write_tcp_mux_frame(
                                &mut *w,
                                &TcpMuxFrame::new(
                                    ChannelId::VirtualDisplay,
                                    Bytes::from(env.encode_to_vec()),
                                ),
                            )
                            .await;
                        }
                        ClientCommand::DestroyVirtualDisplay { display_id } => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::VirtualDisplay(
                                    proto::VirtualDisplayCommand {
                                        command: Some(
                                            proto::virtual_display_command::Command::Destroy(
                                                proto::DestroyVirtualDisplay { display_id },
                                            ),
                                        ),
                                    },
                                )),
                            };
                            let mut w = tcp_tx.lock().await;
                            let _ = write_tcp_mux_frame(
                                &mut *w,
                                &TcpMuxFrame::new(
                                    ChannelId::VirtualDisplay,
                                    Bytes::from(env.encode_to_vec()),
                                ),
                            )
                            .await;
                        }
                        ClientCommand::SwitchDisplay { display_id } => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::SwitchDisplay(
                                    proto::SwitchDisplayRequest { display_id },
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
                        ClientCommand::OpenDisplayStream {
                            stream_id,
                            display_id,
                            video,
                        } => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::OpenDisplayStream(
                                    proto::OpenDisplayStreamRequest {
                                        stream_id: u32::from(stream_id),
                                        display_id,
                                        video: Some(video_cfg_to_proto(&video)),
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
                        ClientCommand::CloseDisplayStream { stream_id } => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::CloseDisplayStream(
                                    proto::CloseDisplayStreamRequest {
                                        stream_id: u32::from(stream_id),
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
                        ClientCommand::SetPrivacyMode {
                            black_screen,
                            lock_physical_input,
                        } => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::PrivacyMode(
                                    proto::PrivacyModeRequest {
                                        black_screen,
                                        lock_physical_input,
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
                        ClientCommand::SetHostAudioMute { muted } => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::HostAudioMute(
                                    proto::HostAudioMuteRequest { muted },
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
                        ClientCommand::SetCameraUplink {
                            enabled,
                            width,
                            height,
                            fps,
                        } => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::CameraUplinkConfig(
                                    proto::CameraUplinkConfig {
                                        enabled,
                                        width,
                                        height,
                                        fps,
                                        codec: proto::VideoCodec::H264 as i32,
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
                        ClientCommand::SendSpecialKey { action } => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::SpecialKey(
                                    proto::SpecialKeyCommand {
                                        key: action as i32,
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
                        ClientCommand::SendRemotePower { action, dry_run } => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::RemotePower(
                                    proto::RemotePowerCommand {
                                        action: action as i32,
                                        dry_run,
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
                        ClientCommand::SendFile {
                            transfer_id,
                            path,
                            relative_dir,
                            rate_limit_mbps,
                        } => {
                            if local_files && host_files {
                                uploads.start(transfer_id, path, relative_dir, rate_limit_mbps);
                            } else {
                                let _ = tx_file_ev.try_send(ClientFileTransferEvent::Failed {
                                    transfer_id,
                                    filename: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
                                    direction: "upload".into(),
                                    reason: if local_files { FILES_REVOKED } else { FILES_DISABLED }.into(),
                                });
                            }
                        }
                        ClientCommand::SetFileTransferEnabled(enabled) => {
                            local_files = enabled;
                            if !enabled {
                                uploads.suspend(&mut pending_incoming_offers, &mut incoming_files, FILES_DISABLED).await;
                            }
                        }
                        ClientCommand::CancelFileTransfer { transfer_id } => {
                            let reason = "cancelled by client";
                            if let Some(offer) = pending_incoming_offers.remove(&transfer_id) {
                                transfers::download_failed(&tx_file_ev, transfer_id, offer.filename, reason.into());
                            } else if let Some(Download { filename: name, receiver: recv, .. }) = incoming_files.remove(&transfer_id) {
                                recv.lock().unwrap().discard_part();
                                transfers::download_failed(&tx_file_ev, transfer_id, name, reason.into());
                            } else if !uploads.fail(transfer_id, reason, true) {
                                continue;
                            }
                            transfers::cancel(&tcp_tx, transfer_id, reason).await;
                        }
                        ClientCommand::RequestIdr { stream_id, reason } => {
                            let bypass_cooldown = reason.starts_with("manual")
                                || reason.starts_with("display-switch");
                            if !bypass_cooldown
                                && last_pli_sent.is_some_and(|t| t.elapsed() < CLIENT_PLI_COOLDOWN)
                            {
                                continue;
                            }
                            last_pli_sent = Some(Instant::now());
                            {
                                let mut t = tx_telemetry.write().unwrap();
                                t.pli_requests_sent = t.pli_requests_sent.saturating_add(1);
                            }
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::RequestIdr(
                                    proto::RequestIdr {
                                        stream_id: u32::from(stream_id),
                                        last_received_frame_id: 0,
                                        reason,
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
                        ClientCommand::Reconfigure {
                            preset,
                            video,
                            audio,
                            mute_host_speakers: _,
                            abr_enabled,
                        } => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::ReconfigureStream(
                                    proto::ReconfigureStreamRequest {
                                        preset: proto_from_preset(preset) as i32,
                                        video: Some(video_cfg_to_proto(&video)),
                                        audio: audio.as_ref().map(audio_cfg_to_proto),
                                        abr_enabled: abr_enabled.unwrap_or(true),
                                        clipboard_direction: clip_dir_proto,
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
                        ClientCommand::OfferUdpProfile(new_profile) => {
                            let offer_id = ping_nonce;
                            ping_nonce += 1;
                            let offer_env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::PathMigrationOffer(
                                    proto::PathMigrationOffer {
                                        migration_id: offer_id,
                                        target_profile: proto_from_link_kind(new_profile.kind)
                                            as i32,
                                        probed_mtu_payload: new_profile.max_udp_payload_bytes
                                            as u32,
                                        relay_region: new_profile
                                            .derp_region
                                            .clone()
                                            .unwrap_or_default(),
                                    },
                                )),
                            };
                            let mut w = tcp_tx.lock().await;
                            let _ = write_tcp_mux_frame(
                                &mut *w,
                                &TcpMuxFrame::new(
                                    ChannelId::ControlSignaling,
                                    Bytes::from(offer_env.encode_to_vec()),
                                ),
                            )
                            .await;
                        }
                        ClientCommand::SendChat {
                            message_id,
                            sender_name,
                            text,
                            timestamp_unix,
                        } => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::ChatMessage(
                                    proto::ChatMessage {
                                        message_id,
                                        sender_name,
                                        from_host: false,
                                        text,
                                        timestamp_unix,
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
                        ClientCommand::SendAnnotation(ann) => {
                            let action_proto = match ann.action {
                                ClientAnnotationAction::Stroke => proto::AnnotationAction::Stroke,
                                ClientAnnotationAction::Laser => proto::AnnotationAction::Laser,
                                ClientAnnotationAction::Undo => proto::AnnotationAction::Undo,
                                ClientAnnotationAction::Clear => proto::AnnotationAction::Clear,
                                ClientAnnotationAction::Unspecified => {
                                    proto::AnnotationAction::Unspecified
                                }
                            };
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::AnnotationEvent(
                                    proto::AnnotationEvent {
                                        stroke_id: ann.stroke_id,
                                        action: action_proto as i32,
                                        display_id: ann.display_id,
                                        color_argb: ann.color_argb,
                                        stroke_width: ann.stroke_width,
                                        points: ann
                                            .points
                                            .into_iter()
                                            .take(512)
                                            .map(|(x, y)| proto::AnnotationPoint { x, y })
                                            .collect(),
                                        from_host: false,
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
                        ClientCommand::RequestControlHandoff { reason } => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::ControlHandoffRequest(
                                    proto::ControlHandoffRequest {
                                        request_id: 0,
                                        requester_session_id: 0,
                                        requester_name: String::new(),
                                        reason,
                                        timeout_secs: 25,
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
                        ClientCommand::RespondControlHandoff {
                            request_id,
                            approve,
                            reason,
                        } => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::ControlHandoffDecision(
                                    proto::ControlHandoffDecision {
                                        request_id,
                                        approve,
                                        reason,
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
                        ClientCommand::ReleaseControl { reason } => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::ControlRelease(
                                    proto::ControlReleaseRequest { reason },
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
                        ClientCommand::Disconnect => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::StopStream(
                                    proto::StopStreamRequest {
                                        reason: "client-disconnect".into(),
                                    },
                                )),
                            };
                            let _ = tokio::time::timeout(Duration::from_millis(500), async {
                                let mut w = tcp_tx.lock().await;
                                let _ = write_tcp_mux_frame(
                                    &mut *w,
                                    &TcpMuxFrame::new(
                                        ChannelId::ControlSignaling,
                                        Bytes::from(env.encode_to_vec()),
                                    ),
                                )
                                .await;
                            })
                            .await;
                            break;
                        }
                    }
                }
            }
        }
        warn!("client control/input task stopped");
        uploads.shutdown();
        for (id, offer) in pending_incoming_offers {
            transfers::download_failed(
                &tx_file_ev,
                id,
                offer.filename,
                "session disconnected".into(),
            );
        }
        for (id, Download { filename, .. }) in incoming_files {
            transfers::download_failed(&tx_file_ev, id, filename, "session disconnected".into());
        }
        tx_disconnected.store(true, Ordering::Release);
        let _ = tx_shutdown_sender.send(true);
    });

    let host_platform =
        proto::PlatformOs::try_from(host_hello.platform).unwrap_or(proto::PlatformOs::Unspecified);
    Ok(ConnectOutcome::Connected(Box::new(ActiveClientSession {
        host_id: host_node_id,
        host_name: host_hello.host_name,
        host_platform,
        host_tcp_addr: target_ep.tcp_addr,
        session_id: secrets.session_id,
        link_profile,
        active_link_profile,
        link_warning,
        negotiated,
        negotiated_codec: video_cfg.codec,
        active_video_config,
        active_audio_layout,
        video_rx,
        audio_rx,
        haptics_rx,
        clipboard_rx,
        file_event_rx,
        file_browser_rx,
        power_result_rx,
        chat_rx,
        annotation_rx,
        control_handoff_rx,
        active_stream_config_rx,
        cursor_capture_rx,
        session_permissions,
        control_state,
        cursor_capture_state,
        disconnect_reason,
        privacy_status,
        active_virtual_display_id,
        telemetry,
        client_name: options.client_name,
        resume_token: session_resume_token,
        file_save_dir: client_file_save_dir_shared,
        video_streams,
        audio_ref_tap,
        audio_recorder_tap,
        voice_aec,
        voice_tx_active,
        external_aec_far_end,
        last_voice_tx_ms,
        session_epoch,
        voice_encoder: Mutex::new(None),
        voice_dtx_hangover: std::sync::atomic::AtomicU32::new(0),
        voice_seq: std::sync::atomic::AtomicU16::new(0),
        voice_ts_48k: std::sync::atomic::AtomicU32::new(0),
        asr_seq: std::sync::atomic::AtomicU64::new(0),
        next_transfer_id: AtomicU64::new(0),
        camera_frame_seq: std::sync::atomic::AtomicU32::new(0),
        camera_latest,
        camera_notify,
        clipboard_engine,
        clipboard_enabled: client_clipboard_enabled,
        clipboard_direction: client_clipboard_direction,
        clipboard_max_bytes: client_clipboard_max_bytes,
        audio_reconfig_tx,
        p0_udp_tx,
        migration_tx,
        network_changed,
        cmd_tx,
        shutdown_tx,
        disconnected,
        first_video_frame_received,
        udp_rx_packets,
    })))
}

fn clamp_video_cfg_to_negotiated(negotiated: &NegotiatedSession, video: &mut StreamVideoConfig) {
    let Some(caps) = &negotiated.effective_capabilities else {
        return;
    };
    let Some(vc) = caps
        .video_codecs
        .iter()
        .find(|c| codec_from_proto(c.codec) == video.codec)
    else {
        return;
    };
    if vc.max_fps > 0 {
        video.fps = video.fps.clamp(15, vc.max_fps.max(15));
    }
    if video.constant_fps {
        video.static_frame_downclock = false;
    }
    if video.chroma == ChromaSubsampling::Yuv444 {
        if vc.supports_yuv444 {
            // Hardware 4:4:4 supported
        } else if vc.supports_sw_yuv444 {
            // SW 4:4:4 ("Sharp Text") guardrail: force static-frame downclock & <= 60fps cap
            video.static_frame_downclock = true;
            video.constant_fps = false;
            video.fps = video.fps.min(60);
        } else {
            video.chroma = ChromaSubsampling::Yuv420;
        }
    }
    if video.color_space == ColorSpace::Bt2020Hdr10 && !vc.supports_hdr10 {
        video.color_space = ColorSpace::Bt709Sdr;
    }
}

fn choose_negotiated_audio_layout(
    negotiated: &NegotiatedSession,
    preferred: AudioChannelLayout,
) -> AudioChannelLayout {
    if let Some(caps) = &negotiated.effective_capabilities {
        let want = audio_layout_to_proto(preferred) as i32;
        if caps.audio_layouts.contains(&want) {
            return preferred;
        }
    }
    AudioChannelLayout::Stereo20
}

fn audio_layout_to_proto(layout: AudioChannelLayout) -> proto::AudioChannelLayout {
    match layout {
        AudioChannelLayout::Stereo20 => proto::AudioChannelLayout::Stereo20,
        AudioChannelLayout::Surround51 => proto::AudioChannelLayout::Surround51,
        AudioChannelLayout::Surround71 => proto::AudioChannelLayout::Surround71,
    }
}

fn audio_cfg_to_proto(cfg: &AudioCaptureConfig) -> proto::AudioStreamConfig {
    proto::AudioStreamConfig {
        layout: audio_layout_to_proto(cfg.layout) as i32,
        sample_rate_hz: cfg.sample_rate_hz,
        bitrate_kbps: cfg.bitrate_kbps,
        frame_duration_ms: u32::from(cfg.frame_duration_ms),
    }
}

/// Single producer per stream. A new IDR supersedes the entire backlog.
/// A P-frame cannot replace its own reference: on overflow retain the
/// decodable prefix and tell the receiver to request a fresh keyframe.
fn push_latest_video(
    tx: &Sender<ReassembledVideoFrame>,
    rx_evict: &Receiver<ReassembledVideoFrame>,
    frame: ReassembledVideoFrame,
) -> bool {
    if frame.is_idr {
        while rx_evict.try_recv().is_ok() {}
    }
    matches!(tx.try_send(frame), Err(TrySendError::Full(_)))
}

fn default_client_capabilities() -> Capabilities {
    Capabilities {
        min_protocol_version: u32::from(PROTOCOL_VERSION),
        max_protocol_version: u32::from(PROTOCOL_VERSION),
        video_codecs: vec![
            VideoCodecCapability {
                codec: proto::VideoCodec::Hevc as i32,
                max_width: 3840,
                max_height: 2160,
                max_fps: 240,
                supports_yuv444: true,
                supports_hdr10: true,
                hardware_accelerated: true,
                supports_sw_yuv444: true,
            },
            VideoCodecCapability {
                codec: proto::VideoCodec::Av1 as i32,
                max_width: 3840,
                max_height: 2160,
                max_fps: 120,
                supports_yuv444: true,
                supports_hdr10: true,
                hardware_accelerated: true,
                supports_sw_yuv444: false,
            },
            VideoCodecCapability {
                codec: proto::VideoCodec::H264 as i32,
                max_width: 3840,
                max_height: 2160,
                max_fps: 240,
                supports_yuv444: true,
                supports_hdr10: false,
                hardware_accelerated: true,
                supports_sw_yuv444: true,
            },
        ],
        audio_layouts: vec![
            proto::AudioChannelLayout::Stereo20 as i32,
            proto::AudioChannelLayout::Surround51 as i32,
            proto::AudioChannelLayout::Surround71 as i32,
        ],
        supports_voice_uplink_opus: true,
        supports_aec3: true,
        supports_asr_text_inject: true,
        supports_relative_mouse: true,
        max_gamepads: 4,
        supports_gamepad_haptics: true,
        supports_gamepad_gyro: true,
        supports_clipboard_lazy_fetch: true,
        clipboard_max_chunk_bytes: 32_768,
        supports_virtual_display: true,
        supports_webrtc_str0m: false,
        supports_virtual_camera: true,
        supports_file_transfer: true,
        max_file_transfer_mb: 1024,
        supports_remote_power: true,
        supports_host_speaker_mute: true,
        supports_multi_stream: true,
        supports_file_browser: true,
        supports_privacy_mode: true,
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

fn choose_negotiated_codec(session: &NegotiatedSession, preferred: VideoCodec) -> VideoCodec {
    if let Some(caps) = &session.effective_capabilities {
        if caps
            .video_codecs
            .iter()
            .any(|c| codec_from_proto(c.codec) == preferred)
        {
            return preferred;
        }
        if let Some(first) = caps.video_codecs.first() {
            return codec_from_proto(first.codec);
        }
    }
    preferred
}

fn codec_from_proto(v: i32) -> VideoCodec {
    match proto::VideoCodec::try_from(v) {
        Ok(proto::VideoCodec::H264) => VideoCodec::H264,
        Ok(proto::VideoCodec::Av1) => VideoCodec::Av1,
        _ => VideoCodec::Hevc,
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

fn proto_from_preset(preset: ScenePreset) -> proto::ScenePresetKind {
    match preset {
        ScenePreset::FpsEsports => proto::ScenePresetKind::FpsEsports,
        ScenePreset::Studio444 => proto::ScenePresetKind::Studio444,
        ScenePreset::MobileEco => proto::ScenePresetKind::MobileEco,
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
            ChromaSubsampling::Yuv420 => proto::ChromaSubsampling::Yuv420 as i32,
            ChromaSubsampling::Yuv444 => proto::ChromaSubsampling::Yuv444 as i32,
        },
        color_space: match cfg.color_space {
            ColorSpace::Bt709Sdr => proto::ColorSpace::Bt709Sdr as i32,
            ColorSpace::Bt2020Hdr10 => proto::ColorSpace::Bt2020Hdr10 as i32,
        },
        target_bitrate_kbps: cfg.target_bitrate_kbps,
        intra_refresh: cfg.intra_refresh,
        static_frame_downclock: cfg.static_frame_downclock,
        constant_fps: cfg.constant_fps,
    }
}

fn current_platform_proto() -> proto::PlatformOs {
    #[cfg(target_os = "linux")]
    {
        proto::PlatformOs::Linux
    }
    #[cfg(target_os = "windows")]
    {
        proto::PlatformOs::Windows
    }
    #[cfg(target_os = "macos")]
    {
        proto::PlatformOs::Macos
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        proto::PlatformOs::Unspecified
    }
}

fn default_profile_for_endpoint(ep: &CandidateEndpoint) -> LinkProfile {
    if let Some(region) = &ep.tailscale_derp_region {
        LinkProfile::tailscale_derp(Some(region.clone()))
    } else if ep.source == EndpointSource::Tailscale
        || prismlink_net::prober::is_tailscale_cgnat_ip(ep.tcp_addr.ip())
    {
        LinkProfile::tailscale_p2p()
    } else {
        LinkProfile::lan_direct()
    }
}

enum ControlSocket {
    Tcp(TcpStream),
    Verified(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

async fn start_tls(
    connector: &TlsConnector,
    tcp: TcpStream,
) -> std::io::Result<tokio_rustls::client::TlsStream<TcpStream>> {
    let _ = tcp.set_nodelay(true);
    let name = ServerName::try_from("localhost")
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    connector.connect(name, tcp).await
}

/// Staggered RFC 8305 Happy Eyeballs TCP connect across all deduplicated candidate endpoints.
/// An immediate OS failure (e.g. `EHOSTUNREACH` / `ECONNREFUSED` on a virtual/firewalled IP)
/// wakes the next candidate immediately so failover takes milliseconds instead of waiting for timeouts.
async fn connect_tcp_candidates(
    ordered: &[CandidateEndpoint],
    total_timeout: Duration,
    verify: Option<&TlsConnector>,
) -> Result<(CandidateEndpoint, ControlSocket), std::io::Error> {
    if ordered.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::AddrNotAvailable,
            "no TCP candidates available",
        ));
    }
    if ordered.len() == 1 && verify.is_none() {
        let ep = ordered[0].clone();
        let stream = tokio::time::timeout(total_timeout, TcpStream::connect(ep.tcp_addr))
            .await
            .map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("TCP connect to {} timed out", ep.tcp_addr),
                )
            })??;
        return Ok((ep, ControlSocket::Tcp(stream)));
    }

    let deadline = tokio::time::Instant::now() + total_timeout;
    type Attempt = (CandidateEndpoint, std::io::Result<ControlSocket>);
    let mut join_set = tokio::task::JoinSet::<Attempt>::new();
    let stagger = Duration::from_millis(150);
    let mut first_err: Option<std::io::Error> = None;

    let spawn_next = |idx: usize, set: &mut tokio::task::JoinSet<Attempt>| {
        let ep = ordered[idx].clone();
        let verify = verify.cloned();
        set.spawn(async move {
            let res = async {
                let tcp = TcpStream::connect(ep.tcp_addr).await?;
                match verify {
                    Some(connector) => {
                        let tls = start_tls(&connector, tcp).await?;
                        Ok(ControlSocket::Verified(Box::new(tls)))
                    }
                    None => Ok(ControlSocket::Tcp(tcp)),
                }
            }
            .await;
            (ep, res)
        });
    };

    spawn_next(0, &mut join_set);
    let mut next_idx = 1usize;

    loop {
        if join_set.is_empty() {
            if next_idx < ordered.len() {
                spawn_next(next_idx, &mut join_set);
                next_idx += 1;
                continue;
            }
            return Err(first_err.unwrap_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "all direct TCP candidates failed",
                )
            }));
        }

        let now = tokio::time::Instant::now();
        if now >= deadline {
            join_set.abort_all();
            return Err(first_err.unwrap_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "TCP connect to host timed out",
                )
            }));
        }

        let wake_at = if next_idx < ordered.len() {
            (now + stagger).min(deadline)
        } else {
            deadline
        };

        tokio::select! {
            joined = join_set.join_next() => {
                match joined {
                    Some(Ok((ep, Ok(stream)))) => {
                        join_set.abort_all();
                        return Ok((ep, stream));
                    }
                    Some(Ok((_ep, Err(err)))) => {
                        if first_err.is_none() {
                            first_err = Some(err);
                        }
                        // Fail-fast: launch the next candidate immediately without waiting for stagger!
                        if next_idx < ordered.len() {
                            spawn_next(next_idx, &mut join_set);
                            next_idx += 1;
                        }
                    }
                    Some(Err(_join_err)) => {}
                    None => {}
                }
            }
            _ = tokio::time::sleep_until(wake_at) => {
                if next_idx < ordered.len() && tokio::time::Instant::now() < deadline {
                    spawn_next(next_idx, &mut join_set);
                    next_idx += 1;
                } else if tokio::time::Instant::now() >= deadline {
                    join_set.abort_all();
                    return Err(first_err.unwrap_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "TCP connect to host timed out",
                        )
                    }));
                }
            }
        }
    }
}

fn disconnect_reason_code(reason: proto::DisconnectReason) -> &'static str {
    match reason {
        proto::DisconnectReason::HostShuttingDown => "host_shutting_down",
        proto::DisconnectReason::HostStopped => "host_stopped",
        proto::DisconnectReason::KickedByAdmin => "kicked_by_admin",
        proto::DisconnectReason::SessionReplaced => "session_replaced",
        proto::DisconnectReason::Unspecified => "host_disconnected",
    }
}

fn decode_disconnect_reason_u8(code: u8) -> ClientDisconnectReason {
    let reason = proto::DisconnectReason::try_from(i32::from(code))
        .unwrap_or(proto::DisconnectReason::Unspecified);
    let detail = match reason {
        proto::DisconnectReason::HostShuttingDown => "remote host is shutting down".to_owned(),
        proto::DisconnectReason::HostStopped => "remote host service stopped".to_owned(),
        proto::DisconnectReason::KickedByAdmin => "disconnected by host administrator".to_owned(),
        proto::DisconnectReason::SessionReplaced => "session replaced".to_owned(),
        proto::DisconnectReason::Unspecified => "remote host disconnected".to_owned(),
    };
    ClientDisconnectReason {
        code: disconnect_reason_code(reason).to_owned(),
        detail,
        allow_reconnect: false,
    }
}

#[cfg(test)]
mod video_queue_tests {
    use super::*;

    fn frame(frame_id: u32, is_idr: bool) -> ReassembledVideoFrame {
        ReassembledVideoFrame {
            frame_id,
            timestamp_us: u64::from(frame_id) * 8333,
            stream_id: 0,
            is_idr,
            has_codec_config: is_idr,
            payload: vec![1],
            fec_recovered_shards: 0,
        }
    }

    #[test]
    fn stalled_decoder_does_not_lose_its_only_keyframe() {
        let (tx, rx) = crossbeam_channel::bounded(2);
        assert!(!push_latest_video(&tx, &rx, frame(1, true)));
        assert!(!push_latest_video(&tx, &rx, frame(2, false)));
        assert!(
            push_latest_video(&tx, &rx, frame(3, false)),
            "queue loss should request a fresh IDR"
        );
        assert_eq!(rx.try_recv().unwrap().frame_id, 1);
        assert_eq!(rx.try_recv().unwrap().frame_id, 2);
    }

    #[test]
    fn recovery_idr_replaces_stale_backlog() {
        let (tx, rx) = crossbeam_channel::bounded(2);
        tx.try_send(frame(1, true)).unwrap();
        tx.try_send(frame(2, false)).unwrap();
        assert!(!push_latest_video(&tx, &rx, frame(4, true)));
        assert_eq!(rx.try_recv().unwrap().frame_id, 4);
        assert!(rx.is_empty());
    }
}

#[cfg(test)]
mod tcp_failover_tests {
    use super::*;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn pinned_failover_waits_for_the_verified_host() {
        let expected = IdentityKeypair::generate();
        let previous = IdentityKeypair::generate();
        let client = IdentityKeypair::generate();
        let connector = TlsConnector::from(
            build_tls13_client_config(&client, PeerTrustPolicy::Pinned(expected.node_id()))
                .unwrap(),
        );
        let mut candidates = Vec::new();
        for host in [&previous, &expected] {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            candidates.push(CandidateEndpoint {
                source: EndpointSource::LanMdns,
                tcp_addr: addr,
                udp_addr: addr,
                tailscale_derp_region: None,
            });
            let acceptor = tokio_rustls::TlsAcceptor::from(
                prismlink_net::build_tls13_server_config(
                    host,
                    PeerTrustPolicy::Pinned(client.node_id()),
                )
                .unwrap(),
            );
            tokio::spawn(async move {
                let (stream, _) = listener.accept().await.unwrap();
                let _ = acceptor.accept(stream).await;
            });
        }
        let (winner, socket) =
            connect_tcp_candidates(&candidates, Duration::from_secs(2), Some(&connector))
                .await
                .unwrap();
        assert_eq!(winner, candidates[1]);
        assert!(matches!(socket, ControlSocket::Verified(_)));
    }

    #[tokio::test]
    async fn connect_tcp_candidates_fails_over_from_dead_primary_to_live_secondary() {
        // Reserve a closed localhost port as dead candidate[0]
        let dead_sock = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_addr = dead_sock.local_addr().unwrap();
        drop(dead_sock);

        // Live listener as candidate[1]
        let live_sock = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let live_addr = live_sock.local_addr().unwrap();

        let candidates = vec![
            CandidateEndpoint {
                source: EndpointSource::LanMdns,
                tcp_addr: dead_addr,
                udp_addr: dead_addr,
                tailscale_derp_region: None,
            },
            CandidateEndpoint {
                source: EndpointSource::Tailscale,
                tcp_addr: live_addr,
                udp_addr: live_addr,
                tailscale_derp_region: None,
            },
        ];

        let (winner, _stream) = connect_tcp_candidates(&candidates, Duration::from_secs(2), None)
            .await
            .expect("should fail over to live secondary candidate");
        assert_eq!(winner.tcp_addr, live_addr);
        assert_eq!(winner.source, EndpointSource::Tailscale);
    }
}
