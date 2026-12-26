use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use prismlink_media_common::{
    DisplayInfo, ForcedEncoder, SwEncoderPreset, SwRateControl, VideoCodec, sha256_file,
};
use prismlink_net::{TailscaleLocalApi, TailscaleStatus};
use prismlink_protocol::{NodeId, PairUriPayload};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, broadcast, mpsc, oneshot, watch};
use tracing::{info, warn};

use crate::audit::{AuditLogEntry, AuditLogStore};
use crate::host_settings::{
    AdminSessionStateFile, HostAppConfig, PersistedHostSettings, default_audit_log_path,
};
use crate::pairing::{
    ApprovalDecision, AuthorizedClient, PairingManager, PendingApprovalInfo, PinStatusSnapshot,
    SessionPermissions, hash_unattended_password,
};
use crate::power::sync_host_autostart;
use crate::traits::{
    AudioBackend, ClipboardBackend, CreatedVirtualDisplay, InputInjector, PlatformHealthItem,
    VideoPipelineFactory, VirtualCameraBackend, VirtualCameraStatus, VirtualDisplayBackend,
    VirtualDisplaySpec, VirtualMicStatus,
};
use crate::webrtc_str0m::{RunningWebRtcGateway, Str0mWebRtcGateway, load_embedded_asset};
use crate::{HostError, WebRtcGatewayHook};

pub const BOOTSTRAP_TOKEN_TTL: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdminSseEvent {
    Overview,
    Approvals,
    PinStatus,
    RoomChat,
}

impl AdminSseEvent {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Overview => "overview",
            Self::Approvals => "approvals",
            Self::PinStatus => "pin_status",
            Self::RoomChat => "room_chat",
        }
    }
}

/// Metadata tracked for each live connected client session (native UDP/TLS or WebRTC).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveSessionInfo {
    pub session_id: String,
    pub client_name: String,
    pub peer_addr: String,
    pub link_profile: String,
    pub transport: String,
    pub connected_since_unix: u64,
    #[serde(default)]
    pub permissions: SessionPermissions,
    #[serde(default)]
    pub is_controller: bool,
}

pub const ROOM_CHAT_MAX_MESSAGES: usize = 200;
pub const ROOM_CHAT_REPLAY_COUNT: usize = 50;
pub const ROOM_CHAT_IDLE_CLEAR_SECS: u64 = 300;
pub const ROOM_CHAT_CHANNEL_CAP: usize = 64;
pub const ROOM_CHAT_MAX_CHARS: usize = 2048;
pub const ROOM_CHAT_MAX_BYTES: usize = 8192;
const ROOM_CHAT_RATE_BURST: f64 = 5.0;
const ROOM_CHAT_RATE_PER_SEC: f64 = 2.0;

/// Sanitize a room-chat message: normalize line endings, strip C0/C1 control characters
/// (keeping `\n` and `\t`) and Unicode BiDi override/isolate characters, trim, and clamp
/// to both `ROOM_CHAT_MAX_CHARS` characters and `ROOM_CHAT_MAX_BYTES` UTF-8 bytes.
pub fn sanitize_room_chat_text(raw: &str) -> Option<String> {
    let mut cleaned = String::with_capacity(raw.len().min(ROOM_CHAT_MAX_BYTES));
    let mut prev_cr = false;
    for ch in raw.chars() {
        if prev_cr && ch == '\n' {
            prev_cr = false;
            continue;
        }
        prev_cr = false;
        let mapped = if ch == '\r' {
            prev_cr = true;
            '\n'
        } else {
            ch
        };
        let code = mapped as u32;
        let is_disallowed_ctrl = (code <= 0x1F && mapped != '\n' && mapped != '\t')
            || code == 0x7F
            || (0x80..=0x9F).contains(&code)
            || (0x202A..=0x202E).contains(&code)
            || (0x2066..=0x2069).contains(&code)
            || matches!(code, 0x061C | 0x200E | 0x200F);
        if is_disallowed_ctrl {
            continue;
        }
        cleaned.push(mapped);
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(trimmed.len().min(ROOM_CHAT_MAX_BYTES));
    for (chars, ch) in trimmed.chars().enumerate() {
        let next_bytes = out.len() + ch.len_utf8();
        if chars >= ROOM_CHAT_MAX_CHARS || next_bytes > ROOM_CHAT_MAX_BYTES {
            break;
        }
        out.push(ch);
    }
    let final_trimmed = out.trim();
    if final_trimmed.is_empty() {
        None
    } else if final_trimmed.len() == out.len() {
        Some(out)
    } else {
        Some(final_trimmed.to_owned())
    }
}

fn sanitize_sender_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(64));
    for ch in raw.chars() {
        let code = ch as u32;
        if ch.is_control()
            || (0x202A..=0x202E).contains(&code)
            || (0x2066..=0x2069).contains(&code)
            || matches!(code, 0x061C | 0x200E | 0x200F)
        {
            continue;
        }
        if out.chars().count() >= 64 {
            break;
        }
        out.push(ch);
    }
    let trimmed = out.trim();
    if trimmed.is_empty() {
        "Peer".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[derive(Debug, Clone)]
struct RoomChatRateBucket {
    tokens: f64,
    last_refill: Instant,
}

impl RoomChatRateBucket {
    fn new(now: Instant) -> Self {
        Self {
            tokens: ROOM_CHAT_RATE_BURST,
            last_refill: now,
        }
    }

    fn allow(&mut self, now: Instant) -> bool {
        let elapsed = now
            .saturating_duration_since(self.last_refill)
            .as_secs_f64();
        self.last_refill = now;
        self.tokens = (self.tokens + elapsed * ROOM_CHAT_RATE_PER_SEC).min(ROOM_CHAT_RATE_BURST);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// Single meeting-room text chat message exchanged between Host operator and all connected clients.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatLogEntry {
    pub message_id: u64,
    pub sender_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_session_id: Option<String>,
    pub from_host: bool,
    pub text: String,
    pub timestamp_unix: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomChatParticipant {
    pub session_id: String,
    pub client_name: String,
    pub transport: String,
    pub is_controller: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RoomChatSnapshot {
    pub messages: Vec<ChatLogEntry>,
    pub participants: Vec<RoomChatParticipant>,
    pub idle_clear_secs: u64,
}

#[derive(Debug, Default)]
pub(crate) struct RoomChatState {
    pub messages: VecDeque<ChatLogEntry>,
    pub all_disconnected_at: Option<Instant>,
    /// Native peer identities that participated in the current/most-recent room.
    /// After all peers disconnect, history is retained up to 5 minutes for `/admin` and
    /// replayed ONLY to a peer in this set that reconnects within that 5-minute window.
    pub participant_node_ids: HashSet<NodeId>,
    /// Server-authoritative strictly monotonic message ID counter.
    pub next_msg_id: u64,
    /// Per-session token bucket for inbound peer chat messages.
    session_rate: HashMap<u64, RoomChatRateBucket>,
}

impl RoomChatState {
    fn alloc_msg_id(&mut self) -> u64 {
        self.next_msg_id = self.next_msg_id.saturating_add(1);
        self.next_msg_id
    }

    fn reset_room(&mut self) {
        self.messages.clear();
        self.participant_node_ids.clear();
        self.session_rate.clear();
        self.all_disconnected_at = None;
    }

    fn maybe_expire(&mut self, active_count: usize) {
        if active_count == 0
            && let Some(ts) = self.all_disconnected_at
            && ts.elapsed() >= Duration::from_secs(ROOM_CHAT_IDLE_CLEAR_SECS)
        {
            self.reset_room();
        }
    }
}

type NativeFileSender = mpsc::UnboundedSender<(PathBuf, u64, [u8; 32])>;

#[derive(Debug, Clone)]
pub(crate) struct ActiveNativeSessionEntry {
    pub info: ActiveSessionInfo,
    pub client_node_id: NodeId,
    pub auth_source: crate::pairing::TrustSource,
    pub kick_tx: watch::Sender<bool>,
    pub permissions_tx: watch::Sender<SessionPermissions>,
    // Web clients initiate their own downloads through the remote browser.
    pub file_send_tx: Option<NativeFileSender>,
    pub chat_tx: mpsc::Sender<ChatLogEntry>,
}

pub type ApprovalNotifier = Arc<dyn Fn(&PendingApprovalInfo) + Send + Sync>;

/// High-level Host lifecycle / collaboration event emitted to platform-native OS notifications.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostEventNotification {
    ClientConnected {
        client_name: String,
        peer_addr: String,
        link_profile: String,
    },
    ClientDisconnected {
        client_name: String,
        reason: String,
    },
    ChatMessage {
        sender_name: String,
        text: String,
    },
    FileReceived {
        sender_name: String,
        file_name: String,
        size_bytes: u64,
    },
}

pub type HostEventNotifier = Arc<dyn Fn(&HostEventNotification, &str) + Send + Sync>;

/// An unauthenticated request for a code. Never an approvable session.
#[derive(Debug, Clone, Serialize)]
pub struct PairingAttempt {
    pub client_id: String,
    pub client_name: String,
    pub peer_addr: String,
    pub requested_at_unix: u64,
}

pub(crate) struct PendingApprovalEntry {
    pub repair_stamp: Option<prismlink_plugin_core::acl::FileChangeStamp>,
    pub info: PendingApprovalInfo,
    pub expires_at: Instant,
    pub reply: oneshot::Sender<ApprovalDecision>,
}

/// Request sent from `HostAdminHandle` to `HostServer`'s live Network Rebind Supervisor.
pub(crate) struct NetworkRebindRequest {
    pub bind_ip: IpAddr,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub enable_mdns: bool,
    pub host_name: String,
    pub reply: oneshot::Sender<Result<(u16, u16), HostError>>,
}

/// Scheduled loopback `/admin` port rebind executed AFTER flushing `200 OK` (Guardrail #1).
pub(crate) struct PendingAdminRebind {
    pub new_admin_port: u16,
    pub old_admin_port: u16,
    pub deferred_net_rebind: Option<(IpAddr, u16, u16, bool, String)>,
    pub deferred_web_rebind: Option<PersistedHostSettings>,
}

/// Human-readable health check entry enriched with actionable fix instructions for `/admin`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminHealthItem {
    pub component: String,
    pub title: String,
    pub ok: bool,
    pub severity: String, // "ok" | "warn" | "error"
    pub detail: String,
    pub fix_guide: Option<String>,
    pub fix_command: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdminOverviewResponse {
    pub host_id: String,
    pub short_fingerprint: String,
    pub host_name: String,
    pub platform_os: String,
    pub bind_ip: String,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub admin_port: u16,
    pub web_enabled: bool,
    pub web_port: u16,
    pub web_is_https: bool,
    pub web_url: Option<String>,
    pub local_addrs: Vec<String>,
    pub tailscale_ip: Option<String>,
    pub tailscale_state: String,
    pub tailscale_derp_region: Option<String>,
    pub require_pin_always: bool,
    #[serde(default)]
    pub unattended_password_configured: bool,
    #[serde(default)]
    pub relay_key_configured: bool,
    #[serde(default)]
    pub pending_approvals: Vec<PendingApprovalInfo>,
    pub virtual_display_supported: bool,
    pub active_virtual_display_id: Option<u32>,
    pub virtual_camera_supported: bool,
    pub virtual_camera_frames: u64,
    pub displays: Vec<DisplayInfo>,
    pub audio_outputs: Vec<String>,
    pub active_sessions: Vec<ActiveSessionInfo>,
    pub web_active_peers: usize,
    pub hardware_codecs: Vec<String>,
    pub supports_hw_444: bool,
    pub supports_sw_444: bool,
    pub settings: PersistedHostSettings,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rebound_admin_port: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rebound_bootstrap_url: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AdminSettingsPatch {
    pub host_name: Option<String>,
    pub ui_language: Option<String>,
    pub log_level: Option<String>,
    pub autostart_enabled: Option<bool>,
    pub start_minimized_tray: Option<bool>,

    pub bind_ip: Option<String>,
    pub tcp_port: Option<u16>,
    pub udp_port: Option<u16>,
    pub web_port: Option<u16>,
    pub admin_port: Option<u16>,
    pub enable_mdns: Option<bool>,
    pub enable_tailscale_discovery: Option<bool>,
    pub relay_server: Option<Option<String>>,
    pub relay_key: Option<Option<String>>,
    pub require_pin_always: Option<bool>,
    pub require_session_approval: Option<bool>,
    pub skip_approval_for_paired: Option<bool>,
    pub persist_tailscale_whois_trust: Option<bool>,
    pub allow_remote_power: Option<bool>,
    pub enable_webrtc_gateway: Option<bool>,
    pub web_tls_cert: Option<Option<String>>,
    pub web_tls_key: Option<Option<String>>,
    pub max_bitrate_kbps: Option<u32>,
    pub fec_mode: Option<String>,
    pub fec_min_parity_percent: Option<u32>,
    pub link_profile_override: Option<String>,
    pub mtu_override: Option<Option<u16>>,

    pub wayland_backend: Option<String>,
    pub selected_display_id: Option<u32>,
    pub virtual_display_active: Option<bool>,
    pub virtual_display_enabled: Option<bool>,
    pub virtual_display_width: Option<u32>,
    pub virtual_display_height: Option<u32>,
    pub virtual_display_refresh_hz: Option<u32>,
    pub virtual_display_hdr: Option<bool>,
    pub forced_encoder: Option<ForcedEncoder>,
    pub sw_preset: Option<SwEncoderPreset>,
    pub sw_threads: Option<u32>,
    pub sw_rate_control: Option<SwRateControl>,
    pub sw_crf: Option<u32>,
    pub sw_vbv_ms: Option<u32>,
    pub hw_low_latency: Option<bool>,
    pub static_frame_downclock: Option<bool>,
    pub lock_on_disconnect: Option<bool>,
    pub auto_unlock_on_connect: Option<bool>,
    pub privacy_black_screen: Option<bool>,
    pub privacy_lock_physical_input: Option<bool>,

    pub max_concurrent_sessions: Option<u32>,
    pub control_mode: Option<String>,
    pub max_video_streams: Option<u32>,
    pub allow_control_handoff: Option<bool>,
    pub auto_promote_observer_on_disconnect: Option<bool>,
    pub preferred_audio_device: Option<Option<String>>,
    pub mute_host_on_connect: Option<bool>,
    pub virtual_mic_enabled: Option<bool>,
    pub virtual_camera_enabled: Option<bool>,
    pub allow_keyboard_mouse: Option<bool>,
    pub allow_gamepad: Option<bool>,
    pub gamepad_emulation: Option<String>,
    pub clipboard_enabled: Option<bool>,
    pub clipboard_direction: Option<String>,
    pub clipboard_max_mb: Option<u32>,
    pub file_transfer_enabled: Option<bool>,
    pub file_save_dir: Option<String>,
    pub file_max_mb: Option<u32>,
    pub file_rate_limit_mbps: Option<u32>,
    pub file_browser_enabled: Option<bool>,
    pub file_browser_root: Option<Option<String>>,
    pub allow_file_browser_delete: Option<bool>,

    pub notifications_enabled: Option<bool>,
    pub notify_on_connect: Option<bool>,
    pub notify_on_disconnect: Option<bool>,
    pub notify_on_chat: Option<bool>,
    pub notify_on_file_transfer: Option<bool>,

    pub global_prep_cmd: Option<Option<String>>,
    pub global_undo_cmd: Option<Option<String>>,
    pub apps: Option<Vec<HostAppConfig>>,
}

/// Per-device policy patch for `PATCH /admin/api/devices/{client_id}`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct AuthorizedClientPolicyPatch {
    pub allow_auto_unlock: Option<bool>,
    pub skip_approval: Option<bool>,
    pub client_name: Option<String>,
}

/// Dynamic hook that lets `HostAdminHandle` swap live WebRTC gateway state inside `HostServer`.
pub(crate) struct DynamicWebRtcSlot {
    pub gateway: Option<Arc<Str0mWebRtcGateway>>,
    pub running: Option<RunningWebRtcGateway>,
}

/// Shared control plane used by `admin_http.rs`, native System Tray, and `RunningHostServer`.
/// Reason why the Host server is shutting down (propagated to connected clients via `SessionTerminated`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum HostShutdownKind {
    #[default]
    ServiceStopped = 0,
    OsPowerOff = 1,
}

impl HostShutdownKind {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::OsPowerOff,
            _ => Self::ServiceStopped,
        }
    }
}

pub struct HostAdminState {
    pub host_id: NodeId,
    pub platform_os: &'static str,
    pub tcp_port: RwLock<u16>,
    pub udp_port: RwLock<u16>,
    pub bind_ip: RwLock<IpAddr>,
    pub admin_port: RwLock<u16>,
    pub authorized_clients_path: PathBuf,
    pub(crate) device_policy_path: Option<PathBuf>,
    pub settings_path: PathBuf,
    pub admin_session_path: PathBuf,
    pub settings: RwLock<PersistedHostSettings>,
    pub pairing: Arc<Mutex<PairingManager>>,
    pub video_factory: Arc<dyn VideoPipelineFactory>,
    pub input: Arc<dyn InputInjector>,
    pub audio: Arc<dyn AudioBackend>,
    pub audio_enabled: bool,
    pub clipboard: Option<Arc<dyn ClipboardBackend>>,
    pub virtual_display: Arc<dyn VirtualDisplayBackend>,
    pub virtual_camera: Arc<dyn VirtualCameraBackend>,
    pub gamepad: RwLock<Option<Arc<dyn crate::GamepadInjector>>>,
    pub privacy: RwLock<Arc<dyn crate::PrivacyModeBackend>>,
    pub active_virtual_display: Mutex<Option<CreatedVirtualDisplay>>,
    pub health_checks: Vec<PlatformHealthItem>,
    pub audit_log: Arc<AuditLogStore>,
    pub(crate) active_sessions: RwLock<HashMap<u64, ActiveNativeSessionEntry>>,
    pairing_attempts: Mutex<VecDeque<(Instant, PairingAttempt)>>,
    pub(crate) pending_approvals: Mutex<HashMap<String, PendingApprovalEntry>>,
    pub(crate) approval_notifier: RwLock<Option<ApprovalNotifier>>,
    pub(crate) event_notifier: RwLock<Option<HostEventNotifier>>,
    pub(crate) resumable_sessions: Mutex<HashMap<u64, crate::pairing::ResumableSessionEntry>>,
    pub(crate) argon2_sem: Arc<tokio::sync::Semaphore>,
    pub(crate) webrtc_slot: tokio::sync::Mutex<DynamicWebRtcSlot>,
    pub dynamic_webrtc_hook: Arc<DynamicWebRtcProxy>,
    pub(crate) rebind_net_tx: RwLock<Option<mpsc::UnboundedSender<NetworkRebindRequest>>>,
    pub(crate) admin_server_slot: tokio::sync::Mutex<Option<RunningAdminServer>>,
    pub(crate) settings_patch_lock: tokio::sync::Mutex<()>,
    pub tailscale_api: TailscaleLocalApi,
    pub shutdown_tx: watch::Sender<bool>,
    pub shutdown_kind: AtomicU8,
    pub active_native_tasks: AtomicUsize,
    pub sessions_drained_notify: Notify,
    pub control_arbiter: Arc<crate::ControlArbiter>,
    pub vmic_mixer: Arc<crate::SharedVirtualMicMixer>,
    pub vcam_owner_session_id: AtomicU64,
    bearer_token: String,
    cookie_token: String,
    bootstrap_tokens: Mutex<HashMap<String, Instant>>,
    /// Per-host rate limit for inbound chat OS notifications (prevents notification/process floods).
    chat_notify_last: Mutex<Option<Instant>>,
    /// Host-wide meeting-room chat history shared across Host + all Native & WebRTC sessions.
    pub(crate) room_chat: Mutex<RoomChatState>,
    /// Broadcast channel driving `GET /admin/api/events` SSE push notifications.
    pub(crate) admin_events_tx: broadcast::Sender<AdminSseEvent>,
}

impl HostAdminState {
    pub fn emit_admin_event(&self, kind: AdminSseEvent) {
        let _ = self.admin_events_tx.send(kind);
    }
    /// Atomically claim exclusive ownership of the Host virtual camera for `session_id`.
    /// Returns `true` if `session_id` now owns the virtual camera (either freshly claimed
    /// from idle `0` or already owned by the same `session_id`).
    pub fn try_claim_vcam(&self, session_id: u64) -> bool {
        if session_id == 0 {
            return false;
        }
        match self.vcam_owner_session_id.compare_exchange(
            0,
            session_id,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => true,
            Err(current) => current == session_id,
        }
    }

    /// Record a newly joined session with same-identity 5-minute resume privacy:
    /// - If the room is currently active (`all_disconnected_at.is_none()`), record the peer's
    ///   `NodeId` (when authenticated) and replay up to 50 recent messages of the active meeting.
    /// - If all peers had disconnected:
    ///   - After 5 minutes, history is expired and cleared.
    ///   - Within 5 minutes, ONLY a previously participating `client_node_id` resumes the room
    ///     and receives replay; any unrelated peer or ephemeral WebRTC guest (`None`) starts a
    ///     fresh empty room so prior private history is never leaked.
    pub fn on_session_joined(&self, client_node_id: Option<NodeId>) -> Vec<ChatLogEntry> {
        let mut room = self.room_chat.lock().unwrap();
        if let Some(ts) = room.all_disconnected_at {
            let expired = ts.elapsed() >= Duration::from_secs(ROOM_CHAT_IDLE_CLEAR_SECS);
            let same_participant = !expired
                && client_node_id
                    .map(|nid| room.participant_node_ids.contains(&nid))
                    .unwrap_or(false);
            if !same_participant {
                room.reset_room();
                if let Some(nid) = client_node_id {
                    room.participant_node_ids.insert(nid);
                }
                return Vec::new();
            }
            room.all_disconnected_at = None;
        } else if let Some(nid) = client_node_id {
            room.participant_node_ids.insert(nid);
        }
        let skip = room.messages.len().saturating_sub(ROOM_CHAT_REPLAY_COUNT);
        let out = room.messages.iter().skip(skip).cloned().collect();
        drop(room);
        self.emit_admin_event(AdminSseEvent::Overview);
        out
    }

    /// Record that a session disconnected; prune rate-limit state for gone sessions and,
    /// when total sessions drop to zero, start the 5-minute idle retention timer.
    pub fn on_session_left(&self) {
        let active_ids: HashSet<u64> = self
            .active_sessions
            .read()
            .unwrap()
            .keys()
            .copied()
            .collect();
        let mut room = self.room_chat.lock().unwrap();
        room.session_rate.retain(|sid, _| active_ids.contains(sid));
        if active_ids.is_empty() && room.all_disconnected_at.is_none() {
            room.all_disconnected_at = Some(Instant::now());
        }
        drop(room);
        self.emit_admin_event(AdminSseEvent::Overview);
    }

    /// Validate, rate-limit, sanitize, assign server-authoritative monotonic ID & timestamp,
    /// and broadcast an inbound peer chat message to the Host + all other active sessions.
    pub fn submit_peer_room_chat(
        &self,
        session_id: u64,
        sender_name: String,
        raw_text: &str,
    ) -> Result<ChatLogEntry, HostError> {
        let Some(clean_text) = sanitize_room_chat_text(raw_text) else {
            return Err(HostError::Config("chat message cannot be empty".into()));
        };
        let active_count = self.active_sessions.read().unwrap().len();
        let entry = {
            let mut room = self.room_chat.lock().unwrap();
            room.maybe_expire(active_count);
            let now = Instant::now();
            let allowed = room
                .session_rate
                .entry(session_id)
                .or_insert_with(|| RoomChatRateBucket::new(now))
                .allow(now);
            if !allowed {
                return Err(HostError::Config("chat rate limit exceeded".into()));
            }
            if active_count > 0 {
                room.all_disconnected_at = None;
            }
            let message_id = room.alloc_msg_id();
            let entry = ChatLogEntry {
                message_id,
                sender_name: sanitize_sender_name(&sender_name),
                sender_session_id: Some(session_id.to_string()),
                from_host: false,
                text: clean_text,
                timestamp_unix: unix_now_secs(),
            };
            if room.messages.len() >= ROOM_CHAT_MAX_MESSAGES {
                room.messages.pop_front();
            }
            room.messages.push_back(entry.clone());
            entry
        };
        self.fanout_room_chat(entry.clone(), Some(session_id));
        Ok(entry)
    }

    /// Append a chat entry to the shared Host meeting room and broadcast to ALL active Native
    /// and WebRTC sessions (except `exclude_sid`, which already knows its own sent message).
    pub fn broadcast_room_chat(&self, mut entry: ChatLogEntry, exclude_sid: Option<u64>) {
        let active_count = self.active_sessions.read().unwrap().len();
        {
            let mut room = self.room_chat.lock().unwrap();
            room.maybe_expire(active_count);
            if active_count > 0 {
                room.all_disconnected_at = None;
            }
            if entry.message_id == 0 {
                entry.message_id = room.alloc_msg_id();
            }
            if room.messages.len() >= ROOM_CHAT_MAX_MESSAGES {
                room.messages.pop_front();
            }
            room.messages.push_back(entry.clone());
        }
        self.fanout_room_chat(entry, exclude_sid);
    }

    fn fanout_room_chat(&self, entry: ChatLogEntry, exclude_sid: Option<u64>) {
        let targets: Vec<mpsc::Sender<ChatLogEntry>> = self
            .active_sessions
            .read()
            .unwrap()
            .iter()
            .filter(|(sid, _)| Some(**sid) != exclude_sid)
            .map(|(_, s)| s.chat_tx.clone())
            .collect();
        for tx in targets {
            let _ = tx.try_send(entry.clone());
        }
        self.emit_admin_event(AdminSseEvent::RoomChat);
        if !entry.from_host {
            self.emit_event_notification(HostEventNotification::ChatMessage {
                sender_name: entry.sender_name,
                text: entry.text,
            });
        }
    }

    pub fn list_room_chat_messages(&self) -> Vec<ChatLogEntry> {
        let active_count = self.active_sessions.read().unwrap().len();
        let mut room = self.room_chat.lock().unwrap();
        room.maybe_expire(active_count);
        room.messages.iter().cloned().collect()
    }

    pub fn clear_room_chat(&self) -> usize {
        let mut room = self.room_chat.lock().unwrap();
        let removed = room.messages.len();
        room.reset_room();
        drop(room);
        self.emit_admin_event(AdminSseEvent::RoomChat);
        removed
    }
    /// Emit a Host OS notification if enabled in `PersistedHostSettings` and a platform notifier is attached.
    pub fn emit_event_notification(&self, event: HostEventNotification) {
        let (allowed, ui_lang) = {
            let s = self.settings.read().unwrap();
            let cat_ok = match &event {
                HostEventNotification::ClientConnected { .. } => s.notify_on_connect,
                HostEventNotification::ClientDisconnected { .. } => s.notify_on_disconnect,
                HostEventNotification::ChatMessage { .. } => s.notify_on_chat,
                HostEventNotification::FileReceived { .. } => s.notify_on_file_transfer,
            };
            (s.notifications_enabled && cat_ok, s.ui_language.clone())
        };
        if !allowed {
            return;
        }
        if matches!(event, HostEventNotification::ChatMessage { .. }) {
            let now = Instant::now();
            let mut last = self.chat_notify_last.lock().unwrap();
            if last.is_some_and(|prev| now.duration_since(prev) < Duration::from_secs(3)) {
                return;
            }
            *last = Some(now);
        }
        if let Some(notifier) = self.event_notifier.read().unwrap().clone() {
            notifier(&event, &ui_lang);
        }
    }
}

/// Proxy implementing `WebRtcGatewayHook` so `HostServer` sessions automatically publish frames
/// to whichever `Str0mWebRtcGateway` is currently enabled (even toggled live from Tray / `/admin`).
#[derive(Default)]
pub struct DynamicWebRtcProxy {
    inner: RwLock<Option<Arc<Str0mWebRtcGateway>>>,
}

impl DynamicWebRtcProxy {
    pub fn new(initial: Option<Arc<Str0mWebRtcGateway>>) -> Self {
        Self {
            inner: RwLock::new(initial),
        }
    }

    pub fn set_gateway(&self, gw: Option<Arc<Str0mWebRtcGateway>>) {
        *self.inner.write().unwrap() = gw;
    }

    pub fn active_peer_count(&self) -> usize {
        self.inner
            .read()
            .unwrap()
            .as_ref()
            .map(|g| g.active_peer_count())
            .unwrap_or(0)
    }

    pub fn disconnect_all_peers(&self) -> usize {
        self.inner
            .read()
            .unwrap()
            .as_ref()
            .map(|g| g.disconnect_all_peers())
            .unwrap_or(0)
    }

    pub fn disconnect_password_peers(&self) -> usize {
        self.inner
            .read()
            .unwrap()
            .as_ref()
            .map(|g| g.disconnect_password_peers())
            .unwrap_or(0)
    }
}

impl WebRtcGatewayHook for DynamicWebRtcProxy {
    fn is_enabled(&self) -> bool {
        self.inner.read().unwrap().is_some()
    }

    fn publish_encoded_video(&self, packet: &prismlink_media_common::EncodedPacket) {
        if let Some(gw) = self.inner.read().unwrap().as_ref() {
            gw.publish_encoded_video(packet);
        }
    }

    fn publish_encoded_audio(&self, opus_payload: &[u8], timestamp_48k: u32) {
        if let Some(gw) = self.inner.read().unwrap().as_ref() {
            gw.publish_encoded_audio(opus_payload, timestamp_48k);
        }
    }

    fn set_native_stream_active(&self, active: bool) {
        if let Some(gw) = self.inner.read().unwrap().as_ref() {
            gw.set_native_stream_active(active);
        }
    }

    fn take_idr_request(&self) -> bool {
        self.inner
            .read()
            .unwrap()
            .as_ref()
            .is_some_and(|gw| gw.take_idr_request())
    }

    fn broadcast_chat_json(&self, json: &str) {
        if let Some(gw) = self.inner.read().unwrap().as_ref() {
            gw.broadcast_chat_json(json);
        }
    }

    fn broadcast_annotation_json(&self, json: &str) {
        if let Some(gw) = self.inner.read().unwrap().as_ref() {
            gw.broadcast_annotation_json(json);
        }
    }
}

/// Cheap clonable handle for System Tray, local HTTP `/admin`, and external controllers.
#[derive(Clone)]
pub struct HostAdminHandle {
    pub(crate) state: Arc<HostAdminState>,
}

impl HostAdminHandle {
    pub(crate) fn new(state: Arc<HostAdminState>) -> Self {
        Self { state }
    }

    pub fn bearer_token(&self) -> &str {
        &self.state.bearer_token
    }

    pub fn admin_port(&self) -> u16 {
        *self.state.admin_port.read().unwrap()
    }

    pub fn tcp_port(&self) -> u16 {
        *self.state.tcp_port.read().unwrap()
    }

    pub fn udp_port(&self) -> u16 {
        *self.state.udp_port.read().unwrap()
    }

    pub fn bind_ip(&self) -> IpAddr {
        *self.state.bind_ip.read().unwrap()
    }

    pub fn audit_log(&self) -> Arc<AuditLogStore> {
        self.state.audit_log.clone()
    }

    /// Build a deterministic local `/admin?token=<bootstrap>[&next=<section>]` URL for a specific port.
    pub fn build_bootstrap_url_for_port(&self, port: u16, next_section: Option<&str>) -> String {
        let token = self.issue_bootstrap_token();
        match next_section.and_then(sanitize_next_section) {
            Some(sec) => format!("http://127.0.0.1:{port}/admin?token={token}&next={sec}"),
            None => format!("http://127.0.0.1:{port}/admin?token={token}"),
        }
    }

    pub fn host_id(&self) -> NodeId {
        self.state.host_id
    }

    /// Mint a 30-second single-use Bootstrap Token for opening `/admin` from the native Tray.
    /// Capped at 64 active tokens to prevent unbounded memory growth (M-3).
    pub fn issue_bootstrap_token(&self) -> String {
        const MAX_BOOTSTRAP_TOKENS: usize = 64;
        let tok = random_hex_32();
        let now = Instant::now();
        let mut guard = self.state.bootstrap_tokens.lock().unwrap();
        guard.retain(|_, exp| *exp > now);
        while guard.len() >= MAX_BOOTSTRAP_TOKENS {
            if let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, exp)| **exp)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest_key);
            } else {
                break;
            }
        }
        guard.insert(tok.clone(), now + BOOTSTRAP_TOKEN_TTL);
        tok
    }

    /// Build a deterministic local `/admin?token=<bootstrap>[&next=<section>]` URL for Tray clicks.
    pub fn build_tray_admin_url(&self, next_section: Option<&str>) -> String {
        let port = self.admin_port();
        let token = self.issue_bootstrap_token();
        match next_section.and_then(sanitize_next_section) {
            Some(sec) => format!("http://127.0.0.1:{port}/admin?token={token}&next={sec}"),
            None => format!("http://127.0.0.1:{port}/admin?token={token}"),
        }
    }

    fn consume_bootstrap_token(&self, candidate: &str) -> bool {
        let now = Instant::now();
        let mut guard = self.state.bootstrap_tokens.lock().unwrap();
        guard.retain(|_, exp| *exp > now);
        let matched_key = guard
            .keys()
            .find(|k| constant_time_eq_bytes(k.as_bytes(), candidate.as_bytes()))
            .cloned();
        if let Some(key) = matched_key {
            guard.remove(&key);
            true
        } else {
            false
        }
    }

    pub fn request_shutdown(&self) {
        self.request_shutdown_with_kind(HostShutdownKind::ServiceStopped);
    }

    pub fn request_shutdown_with_kind(&self, kind: HostShutdownKind) {
        // Never downgrade an OsPowerOff signal back to ServiceStopped if SIGTERM follows logind/OS poweroff.
        if kind == HostShutdownKind::OsPowerOff {
            self.state
                .shutdown_kind
                .store(HostShutdownKind::OsPowerOff as u8, Ordering::Release);
        }
        let _ = self.state.shutdown_tx.send(true);
    }

    pub fn current_shutdown_kind(&self) -> HostShutdownKind {
        HostShutdownKind::from_u8(self.state.shutdown_kind.load(Ordering::Acquire))
    }

    pub async fn wait_for_shutdown_request(&self) {
        let mut rx = self.state.shutdown_tx.subscribe();
        while !*rx.borrow() {
            if rx.changed().await.is_err() {
                break;
            }
        }
    }

    pub fn active_sessions(&self) -> Vec<ActiveSessionInfo> {
        self.state
            .active_sessions
            .read()
            .unwrap()
            .iter()
            .map(|(&sid, e)| {
                let mut info = e.info.clone();
                info.is_controller = self.state.control_arbiter.is_controller(sid);
                info
            })
            .collect()
    }

    pub fn grant_control_to_session(&self, session_id_str: &str) -> Result<(), String> {
        let id = session_id_str
            .parse::<u64>()
            .map_err(|_| "invalid session_id".to_owned())?;
        if let Some(entry) = self.state.active_sessions.read().unwrap().get(&id)
            && entry.info.transport == "native-udp"
            && self
                .state
                .cap_permissions(&entry.client_node_id, SessionPermissions::default())
                .view_only
        {
            return Err("device only permits viewing".into());
        }
        let allow_handoff = self.state.settings.read().unwrap().allow_control_handoff;
        self.state
            .control_arbiter
            .admin_grant_control(id, allow_handoff)?;
        if let Some(entry) = self.state.active_sessions.write().unwrap().get_mut(&id) {
            entry.info.permissions.view_only = false;
            entry.info.is_controller = true;
        }
        Ok(())
    }

    pub fn disconnect_session(&self, session_id_str: &str) -> bool {
        if let Ok(id) = session_id_str.parse::<u64>()
            && let Some(entry) = self.state.active_sessions.read().unwrap().get(&id)
        {
            let _ = entry.kick_tx.send(true);
            return true;
        }
        false
    }

    pub fn disconnect_all_sessions(&self) -> usize {
        let entries: Vec<watch::Sender<bool>> = self
            .state
            .active_sessions
            .read()
            .unwrap()
            .values()
            .map(|e| e.kick_tx.clone())
            .collect();
        let native_count = entries.len();
        for tx in entries {
            let _ = tx.send(true);
        }
        let web_count = self.state.dynamic_webrtc_hook.disconnect_all_peers();
        native_count.saturating_add(web_count)
    }

    pub fn set_approval_notifier(&self, notifier: Option<ApprovalNotifier>) {
        *self.state.approval_notifier.write().unwrap() = notifier;
    }

    pub fn set_event_notifier(&self, notifier: Option<HostEventNotifier>) {
        *self.state.event_notifier.write().unwrap() = notifier;
    }

    /// Emit a Host OS notification if enabled in `PersistedHostSettings` and a platform notifier is attached.
    pub fn emit_event_notification(&self, event: HostEventNotification) {
        self.state.emit_event_notification(event);
    }

    /// Set or clear the fixed unattended access password (strictly Argon2id-hashed off the Tokio worker).
    pub async fn set_unattended_password(
        &self,
        password: Option<String>,
    ) -> Result<AdminOverviewResponse, HostError> {
        let new_hash = match password {
            Some(pw) if !pw.is_empty() => {
                let hashed = tokio::task::spawn_blocking(move || hash_unattended_password(&pw))
                    .await
                    .map_err(|e| HostError::Config(format!("password hash task failed: {e}")))??;
                Some(hashed)
            }
            _ => None,
        };
        let action_detail = if new_hash.is_some() {
            "unattended Argon2id password configured"
        } else {
            "unattended password cleared"
        };
        {
            let mut s = self.state.settings.write().unwrap();
            s.unattended_password_hash = new_hash;
            if let Err(e) = s.save_atomic(&self.state.settings_path) {
                warn!(error = %e, "Failed to persist host.toml after password change");
            }
        }
        // Invalidate any 30s resumable tokens created via the prior unattended password (C-1).
        self.state
            .resumable_sessions
            .lock()
            .unwrap()
            .retain(|_, entry| entry.via != crate::pairing::TrustSource::UnattendedPassword);
        // Immediately kick all live native and WebRTC sessions authenticated via unattended password (M-2).
        let pw_kick_txs: Vec<watch::Sender<bool>> = self
            .state
            .active_sessions
            .read()
            .unwrap()
            .values()
            .filter(|e| e.auth_source == crate::pairing::TrustSource::UnattendedPassword)
            .map(|e| e.kick_tx.clone())
            .collect();
        for tx in pw_kick_txs {
            let _ = tx.send(true);
        }
        let _ = self.state.dynamic_webrtc_hook.disconnect_password_peers();
        self.state.audit_log.record(
            "password_updated",
            "LocalAdmin",
            self.state.host_id.short_fingerprint(),
            "127.0.0.1",
            "Loopback",
            action_detail,
        );
        Ok(self.overview().await)
    }

    pub(crate) fn notify_pairing_attempt(&self, id: NodeId, name: &str, addr: SocketAddr) {
        let mut attempts = self.state.pairing_attempts.lock().unwrap();
        let now = Instant::now();
        attempts.retain(|(t, _)| now.duration_since(*t) < Duration::from_secs(30));
        let client_id = id.to_string();
        if attempts.len() >= 6
            || attempts.iter().any(|(t, a)| {
                a.client_id == client_id || now.duration_since(*t) < Duration::from_secs(3)
            })
        {
            return;
        }
        attempts.push_back((
            now,
            PairingAttempt {
                client_id,
                client_name: name.chars().filter(|c| !c.is_control()).take(48).collect(),
                peer_addr: addr.to_string(),
                requested_at_unix: unix_now_secs(),
            },
        ));
        drop(attempts);
        self.state.emit_admin_event(AdminSseEvent::Approvals);
    }
    pub fn pairing_attempts(&self) -> Vec<PairingAttempt> {
        self.state
            .pairing_attempts
            .lock()
            .unwrap()
            .iter()
            .filter(|(t, _)| t.elapsed() < Duration::from_secs(30))
            .map(|(_, a)| a.clone())
            .collect()
    }

    pub(crate) fn register_pending_approval(
        &self,
        client_id: &NodeId,
        client_name: &str,
        peer_addr: SocketAddr,
        via: &str,
        ttl: Duration,
        repair_stamp: Option<prismlink_plugin_core::acl::FileChangeStamp>,
    ) -> (String, oneshot::Receiver<ApprovalDecision>) {
        let req_id = random_hex_32();
        let now = Instant::now();
        let info = PendingApprovalInfo {
            request_id: req_id.clone(),
            client_id: client_id.to_string(),
            client_name: client_name.to_owned(),
            peer_addr: peer_addr.to_string(),
            via: via.to_owned(),
            requested_at_unix: unix_now_secs(),
            remaining_secs: ttl.as_secs(),
        };
        let (tx, rx) = oneshot::channel();
        {
            let mut guard = self.state.pending_approvals.lock().unwrap();
            guard.retain(|_, entry| entry.expires_at > now);
            // Bound pending approval queue to 16 entries so flooders cannot grow RAM unboundedly.
            if guard.len() >= 16
                && let Some(oldest) = guard
                    .iter()
                    .min_by_key(|(_, e)| e.expires_at)
                    .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest);
            }
            guard.insert(
                req_id.clone(),
                PendingApprovalEntry {
                    repair_stamp,
                    info: info.clone(),
                    expires_at: now + ttl,
                    reply: tx,
                },
            );
        }
        if let Some(notifier) = self.state.approval_notifier.read().unwrap().clone() {
            notifier(&info);
        }
        self.state.emit_admin_event(AdminSseEvent::Approvals);
        (req_id, rx)
    }

    pub(crate) fn remove_pending_approval(&self, request_id: &str) {
        self.state
            .pending_approvals
            .lock()
            .unwrap()
            .remove(request_id);
        self.state.emit_admin_event(AdminSseEvent::Approvals);
    }

    pub fn list_pending_approvals(&self) -> Vec<PendingApprovalInfo> {
        let now = Instant::now();
        let mut guard = self.state.pending_approvals.lock().unwrap();
        guard.retain(|_, entry| entry.expires_at > now);
        guard
            .values()
            .map(|entry| {
                let mut info = entry.info.clone();
                info.remaining_secs = entry.expires_at.saturating_duration_since(now).as_secs();
                info
            })
            .collect()
    }

    pub fn decide_pending_approval(&self, request_id: &str, decision: ApprovalDecision) -> bool {
        let entry = self
            .state
            .pending_approvals
            .lock()
            .unwrap()
            .remove(request_id);
        let Some(entry) = entry else {
            return false;
        };
        self.state.emit_admin_event(AdminSseEvent::Approvals);
        self.state.emit_admin_event(AdminSseEvent::Overview);
        let detail = match &decision {
            ApprovalDecision::Accept(p) if p.view_only => "approved (view_only)".to_owned(),
            ApprovalDecision::Accept(_) => "approved (full_control)".to_owned(),
            ApprovalDecision::Reject(r) => format!("rejected ({r})"),
        };
        self.state.audit_log.record(
            "session_approval",
            &entry.info.client_name,
            &entry.info.client_id,
            &entry.info.peer_addr,
            "TLS",
            detail,
        );
        entry.reply.send(decision).is_ok()
    }

    pub fn update_session_permissions(
        &self,
        session_id_str: &str,
        perms: SessionPermissions,
    ) -> bool {
        let Ok(id) = session_id_str.parse::<u64>() else {
            return false;
        };
        let (auto_promote, allow_handoff) = {
            let s = self.state.settings.read().unwrap();
            (
                s.auto_promote_observer_on_disconnect,
                s.allow_control_handoff,
            )
        };
        let perms = {
            let mut sessions = self.state.active_sessions.write().unwrap();
            let Some(entry) = sessions.get_mut(&id) else {
                return false;
            };
            let perms = if entry.info.transport == "native-udp" {
                self.state.cap_permissions(&entry.client_node_id, perms)
            } else {
                perms
            };
            entry.info.permissions = perms;
            perms
        };
        // Keep any cached 30s resume token synchronized with admin restrictions (H-1).
        if let Some(resumable) = self.state.resumable_sessions.lock().unwrap().get_mut(&id) {
            resumable.permissions = perms;
        }
        self.state
            .control_arbiter
            .update_base_permissions(id, perms, auto_promote, allow_handoff);
        self.state.emit_admin_event(AdminSseEvent::Overview);
        true
    }

    pub fn patch_session_permissions(
        &self,
        session_id_str: &str,
        patch: &serde_json::Value,
    ) -> Option<SessionPermissions> {
        let id = session_id_str.parse::<u64>().ok()?;
        let (auto_promote, allow_handoff) = {
            let s = self.state.settings.read().unwrap();
            (
                s.auto_promote_observer_on_disconnect,
                s.allow_control_handoff,
            )
        };
        let perms = {
            let mut sessions = self.state.active_sessions.write().unwrap();
            let entry = sessions.get_mut(&id)?;
            let mut perms = entry.info.permissions;
            if let Some(v) = patch.get("allow_keyboard_mouse").and_then(|b| b.as_bool()) {
                perms.allow_keyboard_mouse = v;
            }
            if let Some(v) = patch.get("allow_gamepad").and_then(|b| b.as_bool()) {
                perms.allow_gamepad = v;
            }
            if let Some(v) = patch.get("allow_clipboard").and_then(|b| b.as_bool()) {
                perms.allow_clipboard = v;
            }
            if let Some(v) = patch.get("allow_file_transfer").and_then(|b| b.as_bool()) {
                perms.allow_file_transfer = v;
            }
            if let Some(v) = patch.get("allow_remote_power").and_then(|b| b.as_bool()) {
                perms.allow_remote_power = v;
            }
            if let Some(v) = patch.get("view_only").and_then(|b| b.as_bool()) {
                perms.view_only = v;
            }
            let perms = if entry.info.transport == "native-udp" {
                self.state.cap_permissions(&entry.client_node_id, perms)
            } else {
                perms
            };
            entry.info.permissions = perms;
            perms
        };
        if let Some(resumable) = self.state.resumable_sessions.lock().unwrap().get_mut(&id) {
            resumable.permissions = perms;
        }
        self.state
            .control_arbiter
            .update_base_permissions(id, perms, auto_promote, allow_handoff);
        self.state.emit_admin_event(AdminSseEvent::Overview);
        Some(perms)
    }

    pub fn list_room_chat(&self) -> RoomChatSnapshot {
        let messages = self.state.list_room_chat_messages();
        let mut participants: Vec<RoomChatParticipant> = self
            .state
            .active_sessions
            .read()
            .unwrap()
            .values()
            .map(|entry| {
                let sid = entry.info.session_id.parse::<u64>().unwrap_or(0);
                RoomChatParticipant {
                    session_id: entry.info.session_id.clone(),
                    client_name: entry.info.client_name.clone(),
                    transport: entry.info.transport.clone(),
                    is_controller: self.state.control_arbiter.is_controller(sid),
                }
            })
            .collect();
        participants.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        RoomChatSnapshot {
            messages,
            participants,
            idle_clear_secs: ROOM_CHAT_IDLE_CLEAR_SECS,
        }
    }

    pub fn send_room_chat(&self, text: &str) -> Result<ChatLogEntry, HostError> {
        let Some(cleaned) = sanitize_room_chat_text(text) else {
            return Err(HostError::Config("chat message cannot be empty".into()));
        };
        let host_name = sanitize_sender_name(&self.state.settings.read().unwrap().host_name);
        let now_unix = unix_now_secs();
        let active_count = self.state.active_sessions.read().unwrap().len();
        let entry_msg = {
            let mut room = self.state.room_chat.lock().unwrap();
            room.maybe_expire(active_count);
            if active_count > 0 {
                room.all_disconnected_at = None;
            }
            let message_id = room.alloc_msg_id();
            let entry = ChatLogEntry {
                message_id,
                sender_name: host_name,
                sender_session_id: None,
                from_host: true,
                text: cleaned,
                timestamp_unix: now_unix,
            };
            if room.messages.len() >= ROOM_CHAT_MAX_MESSAGES {
                room.messages.pop_front();
            }
            room.messages.push_back(entry.clone());
            entry
        };
        self.state.fanout_room_chat(entry_msg.clone(), None);
        Ok(entry_msg)
    }

    pub fn clear_room_chat(&self) -> usize {
        self.state.clear_room_chat()
    }

    pub fn list_session_chat(&self, session_id_str: &str) -> Option<Vec<ChatLogEntry>> {
        let id = session_id_str.parse::<u64>().ok()?;
        let exists = self.state.active_sessions.read().unwrap().contains_key(&id);
        exists.then(|| self.state.list_room_chat_messages())
    }

    pub fn send_session_chat(
        &self,
        session_id_str: &str,
        text: &str,
    ) -> Result<ChatLogEntry, HostError> {
        let id = session_id_str
            .parse::<u64>()
            .map_err(|_| HostError::Config("invalid session_id".into()))?;
        let exists = self.state.active_sessions.read().unwrap().contains_key(&id);
        if !exists {
            return Err(HostError::Config("session not found".into()));
        }
        self.send_room_chat(text)
    }

    pub fn list_devices(&self) -> Vec<AuthorizedClient> {
        let mut mgr = self.state.pairing.lock().unwrap();
        let Ok(_guard) = mgr.sync_clients() else {
            return Vec::new();
        };
        mgr.trust_store().list().into_iter().cloned().collect()
    }

    pub fn update_device_policy(
        &self,
        client_id_str: &str,
        patch: AuthorizedClientPolicyPatch,
    ) -> Result<Option<AuthorizedClient>, HostError> {
        let node_id: NodeId = client_id_str
            .parse()
            .map_err(|e| HostError::Config(format!("invalid client_id: {e}")))?;
        let updated = {
            let mut mgr = self.state.pairing.lock().unwrap();
            let _guard = mgr.sync_clients()?;
            let updated = mgr.update_client_policy(
                &node_id,
                patch.allow_auto_unlock,
                patch.skip_approval,
                patch.client_name,
            );
            if updated.is_some() {
                mgr.trust_store()
                    .save_to_path(&self.state.authorized_clients_path)?;
            }
            updated
        };
        if let Some(ref dev) = updated {
            self.state.emit_admin_event(AdminSseEvent::Overview);
            self.state.audit_log.record(
                "device_policy_updated",
                dev.client_name.clone(),
                dev.client_id.to_string(),
                "127.0.0.1",
                "LocalAdmin",
                format!(
                    "allow_auto_unlock={}, skip_approval={}",
                    dev.allow_auto_unlock, dev.skip_approval
                ),
            );
        }
        Ok(updated)
    }

    pub fn revoke_device(&self, client_id_str: &str) -> Result<bool, HostError> {
        let node_id: NodeId = client_id_str
            .parse()
            .map_err(|e| HostError::Config(format!("invalid client_id: {e}")))?;
        let revoked_peer = self.state.forget_peer(&node_id)?;
        let removed = {
            let mut mgr = self.state.pairing.lock().unwrap();
            let _guard = mgr.sync_clients()?;
            let removed = mgr.revoke_client(&node_id).is_some();
            if removed || revoked_peer {
                mgr.invalidate_pin();
                mgr.trust_store()
                    .save_to_path(&self.state.authorized_clients_path)?;
            }
            removed
        };
        // Immediately purge all 30s resumable tokens owned by the revoked device (C-1).
        self.state
            .resumable_sessions
            .lock()
            .unwrap()
            .retain(|_, entry| entry.client_node_id != node_id);
        // Immediately kick all live native sessions belonging to the revoked device (M-2).
        let kick_txs: Vec<watch::Sender<bool>> = self
            .state
            .active_sessions
            .read()
            .unwrap()
            .values()
            .filter(|e| e.client_node_id == node_id)
            .map(|e| e.kick_tx.clone())
            .collect();
        for tx in kick_txs {
            let _ = tx.send(true);
        }
        if removed || revoked_peer {
            self.state.emit_admin_event(AdminSseEvent::Overview);
        }
        Ok(removed || revoked_peer)
    }

    pub async fn pin_status(&self) -> PinStatusSnapshot {
        self.state
            .pairing
            .lock()
            .unwrap()
            .pin_status(Instant::now())
    }

    pub async fn issue_pin(&self) -> PinStatusSnapshot {
        let (host_name, web_port, web_enabled, web_is_https, candidate_addrs) =
            self.collect_pairing_context().await;
        let web_base = if web_enabled {
            let primary_ip = candidate_addrs
                .first()
                .copied()
                .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
            let scheme = if web_is_https { "https" } else { "http" };
            let host_fmt = match primary_ip {
                IpAddr::V4(v4) => v4.to_string(),
                IpAddr::V6(v6) => format!("[{v6}]"),
            };
            Some(format!("{scheme}://{host_fmt}:{web_port}"))
        } else {
            None
        };

        let tcp_port = self.tcp_port();
        let udp_port = self.udp_port();
        let mut mgr = self.state.pairing.lock().unwrap();
        let _ = mgr.issue_pin_with_context(
            Instant::now(),
            Some(&host_name),
            &candidate_addrs,
            tcp_port,
            udp_port,
            web_base.as_deref(),
        );
        mgr.pin_status(Instant::now())
    }

    async fn collect_pairing_context(&self) -> (String, u16, bool, bool, Vec<IpAddr>) {
        let settings = self.state.settings.read().unwrap().clone();
        let (web_enabled, web_port, web_is_https) = {
            let slot = self.state.webrtc_slot.lock().await;
            match &slot.running {
                Some(r) => (true, r.local_addr.port(), r.is_https),
                None => (false, settings.web_port, false),
            }
        };
        let mut addrs = collect_local_ipv4_addrs();
        if settings.enable_tailscale_discovery
            && let Ok(ts) = self.state.tailscale_api.status().await
        {
            for ip in ts.self_ips {
                if !addrs.contains(&ip) {
                    addrs.push(ip);
                }
            }
        }
        let prioritized = PairUriPayload::prioritize_addrs(&addrs);
        (
            settings.host_name,
            web_port,
            web_enabled,
            web_is_https,
            prioritized,
        )
    }

    pub async fn overview(&self) -> AdminOverviewResponse {
        let settings = self.state.settings.read().unwrap().clone();
        let (web_enabled, web_port, web_is_https) = {
            let slot = self.state.webrtc_slot.lock().await;
            match &slot.running {
                Some(r) => (true, r.local_addr.port(), r.is_https),
                None => (false, settings.web_port, false),
            }
        };

        let mut local_ips = collect_local_ipv4_addrs();
        let ts_status: Option<TailscaleStatus> = if settings.enable_tailscale_discovery {
            self.state.tailscale_api.status().await.ok()
        } else {
            None
        };
        let (tailscale_ip, tailscale_state, tailscale_derp_region) = match ts_status {
            Some(ts) => {
                let ts_v4 = ts
                    .self_ips
                    .iter()
                    .copied()
                    .find(|ip| ip.is_ipv4())
                    .or_else(|| ts.self_ips.first().copied());
                for ip in &ts.self_ips {
                    if !local_ips.contains(ip) {
                        local_ips.push(*ip);
                    }
                }
                let state_str = if ts.backend_state.is_empty() {
                    "Unknown".to_owned()
                } else {
                    ts.backend_state
                };
                let derp = if ts.peers.iter().any(|p| p.online && p.relay.is_some()) {
                    ts.peers.iter().find_map(|p| p.relay.clone())
                } else {
                    None
                };
                (ts_v4.map(|ip| ip.to_string()), state_str, derp)
            }
            None => (
                None,
                if settings.enable_tailscale_discovery {
                    "Unavailable".to_owned()
                } else {
                    "Disabled".to_owned()
                },
                None,
            ),
        };

        let prioritized = PairUriPayload::prioritize_addrs(&local_ips);
        let web_url = if web_enabled {
            let primary = prioritized
                .first()
                .copied()
                .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
            let scheme = if web_is_https { "https" } else { "http" };
            let host_disp = match primary {
                IpAddr::V6(v6) => format!("[{v6}]"),
                IpAddr::V4(v4) => v4.to_string(),
            };
            Some(format!("{scheme}://{host_disp}:{web_port}"))
        } else {
            None
        };

        let caps = self.state.video_factory.probe_encoder_capabilities();
        let hardware_codecs: Vec<String> = caps
            .iter()
            .filter(|c| c.hardware_accelerated)
            .map(|c| match c.codec {
                VideoCodec::H264 => "H.264".to_owned(),
                VideoCodec::Hevc => "HEVC".to_owned(),
                VideoCodec::Av1 => "AV1".to_owned(),
            })
            .collect();
        let supports_hw_444 = caps.iter().any(|c| c.supports_yuv444);
        let supports_sw_444 = caps.iter().any(|c| c.supports_sw_yuv444);

        let active_vd_display = self
            .state
            .active_virtual_display
            .lock()
            .unwrap()
            .as_ref()
            .map(|d| d.display.clone());
        let active_virtual_display_id = active_vd_display.as_ref().map(|d| d.display_id);
        let mut displays = self
            .state
            .video_factory
            .probe_displays()
            .unwrap_or_default();
        if let Some(vd) = active_vd_display
            && !displays.iter().any(|d| d.display_id == vd.display_id)
        {
            displays.push(vd);
        }
        let audio_outputs = self.state.audio.list_output_devices();

        let unattended_password_configured = settings.unattended_password_hash.is_some();
        let relay_key_configured = settings
            .relay_key
            .as_deref()
            .is_some_and(|k| !k.trim().is_empty());
        let pending_approvals = self.list_pending_approvals();
        let redacted_settings = settings.redacted();

        AdminOverviewResponse {
            host_id: self.state.host_id.to_string(),
            short_fingerprint: self.state.host_id.short_fingerprint(),
            host_name: settings.host_name.clone(),
            platform_os: self.state.platform_os.to_owned(),
            bind_ip: self.bind_ip().to_string(),
            tcp_port: self.tcp_port(),
            udp_port: self.udp_port(),
            admin_port: self.admin_port(),
            web_enabled,
            web_port,
            web_is_https,
            web_url,
            local_addrs: prioritized.into_iter().map(|ip| ip.to_string()).collect(),
            tailscale_ip,
            tailscale_state,
            tailscale_derp_region,
            require_pin_always: self.state.pairing.lock().unwrap().require_pin_always(),
            unattended_password_configured,
            relay_key_configured,
            pending_approvals,
            virtual_display_supported: self.state.virtual_display.is_supported(),
            active_virtual_display_id,
            virtual_camera_supported: self.state.virtual_camera.is_supported(),
            virtual_camera_frames: self.state.virtual_camera.frames_pushed(),
            displays,
            audio_outputs,
            active_sessions: self.active_sessions(),
            web_active_peers: self.state.dynamic_webrtc_hook.active_peer_count(),
            hardware_codecs,
            supports_hw_444,
            supports_sw_444,
            settings: redacted_settings,
            rebound_admin_port: None,
            rebound_bootstrap_url: None,
        }
    }

    pub async fn health_report(&self) -> Vec<AdminHealthItem> {
        let mut items = Vec::new();
        for raw in &self.state.health_checks {
            items.push(enrich_health_item(raw));
        }

        // Virtual microphone readiness check
        match self.state.audio.check_virtual_mic_readiness() {
            VirtualMicStatus::Ready { device_name } => items.push(AdminHealthItem {
                component: "virtual-microphone".into(),
                title: "Virtual Microphone Uplink".into(),
                ok: true,
                severity: "ok".into(),
                detail: format!("Virtual mic ready ({device_name})"),
                fix_guide: None,
                fix_command: None,
            }),
            VirtualMicStatus::MissingDriver { guidance } => items.push(AdminHealthItem {
                component: "virtual-microphone".into(),
                title: "Virtual Microphone Uplink".into(),
                ok: false,
                severity: "warn".into(),
                detail: guidance,
                fix_guide: Some(
                    "Install or enable a virtual microphone sink for full-duplex voice input."
                        .into(),
                ),
                fix_command: if self.state.platform_os == "linux" {
                    Some("systemctl --user status pipewire pipewire-pulse".into())
                } else {
                    None
                },
            }),
            VirtualMicStatus::PermissionRequired { guidance } => items.push(AdminHealthItem {
                component: "virtual-microphone".into(),
                title: "Virtual Microphone Uplink".into(),
                ok: false,
                severity: "warn".into(),
                detail: guidance,
                fix_guide: Some(
                    "Grant audio / microphone access permission for PrismLink Host.".into(),
                ),
                fix_command: None,
            }),
        }

        // Virtual camera readiness check (Linux zero-sudo PipeWire Video/Source)
        match self.state.virtual_camera.status() {
            VirtualCameraStatus::Ready { device_name } => items.push(AdminHealthItem {
                component: "virtual-camera".into(),
                title: "Virtual Camera Uplink (PipeWire Video/Source)".into(),
                ok: true,
                severity: "ok".into(),
                detail: format!("Ready ({device_name}) · zero-sudo user-space video source"),
                fix_guide: None,
                fix_command: None,
            }),
            VirtualCameraStatus::Unsupported { guidance } => items.push(AdminHealthItem {
                component: "virtual-camera".into(),
                title: "Virtual Camera Uplink".into(),
                ok: false,
                severity: "warn".into(),
                detail: guidance,
                fix_guide: None,
                fix_command: None,
            }),
        }

        // Hardware / Software encoder capability check (honest no-GPU VM SW readiness!)
        let caps = self.state.video_factory.probe_encoder_capabilities();
        let hw_names: Vec<&str> = caps
            .iter()
            .filter(|c| c.hardware_accelerated)
            .map(|c| match c.codec {
                VideoCodec::H264 => "H.264",
                VideoCodec::Hevc => "HEVC",
                VideoCodec::Av1 => "AV1",
            })
            .collect();
        let has_sw = caps.iter().any(|c| !c.hardware_accelerated);
        let has_hw_444 = caps.iter().any(|c| c.supports_yuv444);
        let has_sw_444 = caps.iter().any(|c| c.supports_sw_yuv444);
        items.push(AdminHealthItem {
            component: "hardware-encoder".into(),
            title: "Video Encoding Pipeline".into(),
            ok: !hw_names.is_empty() || has_sw,
            severity: if !hw_names.is_empty() {
                "ok"
            } else if has_sw {
                "warn"
            } else {
                "error"
            }
            .into(),
            detail: if !hw_names.is_empty() {
                format!(
                    "Hardware codecs: {} · 4:4:4 mode: {}",
                    hw_names.join(", "),
                    if has_hw_444 {
                        "HW 4:4:4"
                    } else if has_sw_444 {
                        "SW 4:4:4 (Sharp Text)"
                    } else {
                        "4:2:0 only"
                    }
                )
            } else if has_sw {
                "No hardware GPU detected — Low-Latency Software Encoding (libx264/libx265 ultrafast + zerolatency) active.".into()
            } else {
                "No hardware or software video encoder detected.".into()
            },
            fix_guide: if hw_names.is_empty() {
                Some("On no-GPU VMs, tune Software Preset (ultrafast/superfast) & Threads in Capture & Encoder settings.".into())
            } else {
                None
            },
            fix_command: if hw_names.is_empty() && self.state.platform_os == "linux" {
                Some("vainfo --display drm --device /dev/dri/renderD128".into())
            } else {
                None
            },
        });

        // Tailscale LocalAPI & DERP relay diagnostic
        match self.state.tailscale_api.status().await {
            Ok(ts) if ts.backend_state.eq_ignore_ascii_case("Running") => {
                let ip_str = ts
                    .self_ips
                    .first()
                    .map(|ip| ip.to_string())
                    .unwrap_or_else(|| "unknown".into());
                items.push(AdminHealthItem {
                    component: "tailscale".into(),
                    title: "Tailscale P2P & WhoIs".into(),
                    ok: true,
                    severity: "ok".into(),
                    detail: format!("Running ({ip_str}) · {} peers discovered", ts.peers.len()),
                    fix_guide: None,
                    fix_command: None,
                });
            }
            Ok(ts) => items.push(AdminHealthItem {
                component: "tailscale".into(),
                title: "Tailscale P2P & WhoIs".into(),
                ok: false,
                severity: "warn".into(),
                detail: format!(
                    "Tailscale state: {} (LAN direct still works)",
                    ts.backend_state
                ),
                fix_guide: Some(
                    "Sign in to Tailscale for remote P2P discovery & same-account auto-trust."
                        .into(),
                ),
                fix_command: Some("tailscale up".into()),
            }),
            Err(_) => items.push(AdminHealthItem {
                component: "tailscale".into(),
                title: "Tailscale P2P & WhoIs".into(),
                ok: true,
                severity: "warn".into(),
                detail:
                    "Tailscale daemon not detected (LAN Direct & mDNS remain fully operational)."
                        .into(),
                fix_guide: Some(
                    "Optional: install Tailscale for zero-config remote access outside LAN.".into(),
                ),
                fix_command: Some("tailscale status".into()),
            }),
        }

        items
    }

    pub async fn update_settings(
        &self,
        patch: AdminSettingsPatch,
    ) -> Result<AdminOverviewResponse, HostError> {
        let (ov, pending) = self.update_settings_with_rebind(patch).await?;
        if let Some(p) = pending {
            self.clone().execute_pending_admin_rebind(p).await;
        }
        Ok(ov)
    }

    pub(crate) async fn update_settings_with_rebind(
        &self,
        patch: AdminSettingsPatch,
    ) -> Result<(AdminOverviewResponse, Option<PendingAdminRebind>), HostError> {
        let _patch_guard = self.state.settings_patch_lock.lock().await;
        let old_settings = self.state.settings.read().unwrap().clone();
        let old_tcp = self.tcp_port();
        let old_udp = self.udp_port();
        let old_admin = self.admin_port();
        let old_bind_ip = self.bind_ip();
        let old_web_port = {
            let slot = self.state.webrtc_slot.lock().await;
            slot.running
                .as_ref()
                .map(|r| r.local_addr.port())
                .unwrap_or(old_settings.web_port)
        };
        let old_web_enabled = self.state.webrtc_slot.lock().await.running.is_some();

        let mut settings = old_settings.clone();
        if let Some(name) = patch.host_name {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                settings.host_name = trimmed.chars().take(48).collect();
            }
        }
        if let Some(lang) = patch.ui_language {
            match lang.trim() {
                "zh-CN" | "en" | "system" => settings.ui_language = lang.trim().to_owned(),
                "auto" => settings.ui_language = "system".to_owned(),
                _ => {}
            }
        }
        if let Some(lvl) = patch.log_level
            && matches!(lvl.as_str(), "error" | "warn" | "info" | "debug")
        {
            settings.log_level = lvl;
        }
        if let Some(v) = patch.autostart_enabled {
            settings.autostart_enabled = v;
        }
        if let Some(v) = patch.start_minimized_tray {
            settings.start_minimized_tray = v;
        }
        if let Some(ref ip_str) = patch.bind_ip {
            let parsed: IpAddr = ip_str
                .trim()
                .parse()
                .map_err(|_| HostError::Config(format!("invalid bind_ip: {ip_str}")))?;
            settings.bind_ip = parsed.to_string();
        }
        if let Some(p) = patch.tcp_port {
            settings.tcp_port = p;
        }
        if let Some(p) = patch.udp_port {
            settings.udp_port = p;
        }
        if let Some(p) = patch.web_port {
            settings.web_port = p;
        }
        if let Some(p) = patch.admin_port {
            settings.admin_port = p;
        }
        if let Some(v) = patch.enable_mdns {
            settings.enable_mdns = v;
        }
        if let Some(v) = patch.enable_tailscale_discovery {
            settings.enable_tailscale_discovery = v;
        }
        if let Some(srv) = patch.relay_server {
            settings.relay_server = srv.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        }
        if let Some(rk) = patch.relay_key {
            settings.relay_key = rk.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        }
        if let Some(req_pin) = patch.require_pin_always {
            settings.require_pin_always = req_pin;
        }
        if let Some(v) = patch.require_session_approval {
            settings.require_session_approval = v;
        }
        if let Some(v) = patch.skip_approval_for_paired {
            settings.skip_approval_for_paired = v;
        }
        if let Some(v) = patch.persist_tailscale_whois_trust {
            settings.persist_tailscale_whois_trust = v;
        }
        if let Some(v) = patch.allow_remote_power {
            settings.allow_remote_power = v;
        }
        if let Some(v) = patch.enable_webrtc_gateway {
            settings.enable_webrtc_gateway = v;
        }
        if let Some(cert) = patch.web_tls_cert {
            settings.web_tls_cert = cert.filter(|s| !s.trim().is_empty());
        }
        if let Some(key) = patch.web_tls_key {
            settings.web_tls_key = key.filter(|s| !s.trim().is_empty());
        }
        if let Some(v) = patch.max_bitrate_kbps {
            settings.max_bitrate_kbps = v.clamp(1_000, 200_000);
        }
        if let Some(v) = patch.fec_mode {
            match v.trim() {
                "auto" | "manual" => settings.fec_mode = v.trim().to_owned(),
                "low" => {
                    settings.fec_mode = "manual".to_owned();
                    settings.fec_min_parity_percent = 5;
                }
                "high" => {
                    settings.fec_mode = "manual".to_owned();
                    settings.fec_min_parity_percent = 20;
                }
                _ => {}
            }
        }
        if let Some(v) = patch.fec_min_parity_percent {
            settings.fec_min_parity_percent = v.clamp(0, 50);
        }
        if let Some(v) = patch.link_profile_override
            && matches!(
                v.as_str(),
                "auto" | "lan" | "tailscale_p2p" | "tailscale_derp" | "relay_p2p" | "relay_tunnel"
            )
        {
            settings.link_profile_override = v;
        }
        if let Some(mtu) = patch.mtu_override {
            settings.mtu_override = mtu.map(|m| m.clamp(1000, 1460));
        }
        if let Some(wb) = patch.wayland_backend
            && matches!(wb.as_str(), "auto" | "kde" | "gnome" | "wlroots" | "portal")
        {
            settings.wayland_backend = wb;
        }
        if let Some(did) = patch.selected_display_id {
            settings.selected_display_id = did;
            let _ = self.state.video_factory.select_display(did);
        }
        if let Some(v) = patch.virtual_display_enabled {
            settings.virtual_display_enabled = v;
        }
        if let Some(w) = patch.virtual_display_width {
            settings.virtual_display_width = w.clamp(640, 7680);
        }
        if let Some(h) = patch.virtual_display_height {
            settings.virtual_display_height = h.clamp(480, 4320);
        }
        if let Some(hz) = patch.virtual_display_refresh_hz {
            settings.virtual_display_refresh_hz = hz.clamp(30, 240);
        }
        if let Some(hdr) = patch.virtual_display_hdr {
            settings.virtual_display_hdr = hdr;
        }
        if let Some(enc) = patch.forced_encoder {
            settings.forced_encoder = enc;
        }
        if let Some(preset) = patch.sw_preset {
            settings.sw_preset = preset;
        }
        if let Some(threads) = patch.sw_threads {
            settings.sw_threads = threads.min(32);
        }
        if let Some(rc) = patch.sw_rate_control {
            settings.sw_rate_control = rc;
        }
        if let Some(crf) = patch.sw_crf {
            settings.sw_crf = crf.clamp(18, 35);
        }
        if let Some(vbv) = patch.sw_vbv_ms {
            settings.sw_vbv_ms = vbv.clamp(16, 500);
        }
        if let Some(v) = patch.hw_low_latency {
            settings.hw_low_latency = v;
        }
        if let Some(v) = patch.static_frame_downclock {
            settings.static_frame_downclock = v;
        }
        if let Some(v) = patch.lock_on_disconnect {
            settings.lock_on_disconnect = v;
        }
        if let Some(v) = patch.auto_unlock_on_connect {
            settings.auto_unlock_on_connect = v;
        }
        if let Some(v) = patch.privacy_black_screen {
            settings.privacy_black_screen = v;
        }
        if let Some(v) = patch.privacy_lock_physical_input {
            settings.privacy_lock_physical_input = v;
        }
        if let Some(v) = patch.max_concurrent_sessions {
            settings.max_concurrent_sessions = v.clamp(1, 16);
        }
        if let Some(ref mode) = patch.control_mode {
            let normalized = match mode.trim().to_ascii_lowercase().as_str() {
                "shared" => "shared",
                _ => "exclusive",
            };
            settings.control_mode = normalized.to_owned();
            let allow_handoff = settings.allow_control_handoff;
            self.state
                .control_arbiter
                .set_shared_control_mode(normalized == "shared", allow_handoff);
        }
        if let Some(v) = patch.max_video_streams {
            settings.max_video_streams = v.clamp(1, 4);
        }
        if let Some(v) = patch.allow_control_handoff {
            settings.allow_control_handoff = v;
            self.state.control_arbiter.broadcast_policy_refresh(v);
        }
        if let Some(v) = patch.auto_promote_observer_on_disconnect {
            settings.auto_promote_observer_on_disconnect = v;
        }
        if let Some(dev) = patch.preferred_audio_device {
            settings.preferred_audio_device = dev.filter(|s| !s.trim().is_empty());
        }
        if let Some(v) = patch.mute_host_on_connect {
            settings.mute_host_on_connect = v;
        }
        if let Some(v) = patch.virtual_mic_enabled {
            settings.virtual_mic_enabled = v;
            if !v {
                self.state.vmic_mixer.stop_all();
            }
        }
        if let Some(v) = patch.virtual_camera_enabled {
            settings.virtual_camera_enabled = v;
            if !v {
                self.state.virtual_camera.stop();
            }
        }
        if let Some(v) = patch.allow_keyboard_mouse {
            settings.allow_keyboard_mouse = v;
        }
        if let Some(v) = patch.allow_gamepad {
            settings.allow_gamepad = v;
        }
        if let Some(v) = patch.gamepad_emulation {
            match v.trim() {
                "xbox360" | "x360" => settings.gamepad_emulation = "xbox360".to_owned(),
                "dualsense" | "ds4" | "auto" => settings.gamepad_emulation = "dualsense".to_owned(),
                _ => {}
            }
        }
        if let Some(v) = patch.clipboard_enabled {
            settings.clipboard_enabled = v;
        }
        if let Some(v) = patch.clipboard_direction
            && matches!(
                v.as_str(),
                "bidirectional" | "client_to_host" | "host_to_client"
            )
        {
            settings.clipboard_direction = v;
        }
        if let Some(v) = patch.clipboard_max_mb {
            settings.clipboard_max_mb = v.clamp(1, 256);
        }
        if let Some(v) = patch.file_transfer_enabled {
            settings.file_transfer_enabled = v;
        }
        if let Some(dir) = patch.file_save_dir
            && !dir.trim().is_empty()
        {
            settings.file_save_dir = dir.trim().to_owned();
        }
        if let Some(v) = patch.file_max_mb {
            settings.file_max_mb = v.clamp(1, 16_384);
        }
        if let Some(v) = patch.file_rate_limit_mbps {
            settings.file_rate_limit_mbps = v.clamp(5, 100);
        }
        if let Some(v) = patch.file_browser_enabled {
            settings.file_browser_enabled = v;
        }
        if let Some(root) = patch.file_browser_root {
            settings.file_browser_root = root.filter(|s| !s.trim().is_empty());
        }
        if let Some(v) = patch.allow_file_browser_delete {
            settings.allow_file_browser_delete = v;
        }
        if let Some(v) = patch.notifications_enabled {
            settings.notifications_enabled = v;
        }
        if let Some(v) = patch.notify_on_connect {
            settings.notify_on_connect = v;
        }
        if let Some(v) = patch.notify_on_disconnect {
            settings.notify_on_disconnect = v;
        }
        if let Some(v) = patch.notify_on_chat {
            settings.notify_on_chat = v;
        }
        if let Some(v) = patch.notify_on_file_transfer {
            settings.notify_on_file_transfer = v;
        }
        if let Some(cmd) = patch.global_prep_cmd {
            settings.global_prep_cmd = cmd.filter(|s| !s.trim().is_empty());
        }
        if let Some(cmd) = patch.global_undo_cmd {
            settings.global_undo_cmd = cmd.filter(|s| !s.trim().is_empty());
        }
        if let Some(mut apps) = patch.apps {
            if apps.is_empty() {
                apps.push(HostAppConfig::default());
            }
            settings.apps = apps;
        }

        // Guardrail #1: Validate all 4 ports (distinct, non-zero) & pre-probe any newly claimed port
        // while allowing clean port swaps among ports already held by THIS process.
        let new_bind_ip: IpAddr = settings
            .bind_ip
            .parse()
            .map_err(|_| HostError::Config(format!("invalid bind_ip: {}", settings.bind_ip)))?;
        validate_ports_and_probe(
            new_bind_ip,
            old_bind_ip,
            (old_tcp, old_udp, old_web_port, old_admin),
            (
                settings.tcp_port,
                settings.udp_port,
                settings.web_port,
                settings.admin_port,
            ),
            settings.enable_webrtc_gateway,
        )?;

        let admin_port_changed = old_admin != 0 && settings.admin_port != old_admin;
        let tcp_or_udp_changed = settings.tcp_port != old_tcp
            || settings.udp_port != old_udp
            || new_bind_ip != old_bind_ip
            || settings.enable_mdns != old_settings.enable_mdns
            || settings.host_name != old_settings.host_name;
        let web_needs_rebind = settings.enable_webrtc_gateway != old_web_enabled
            || (settings.enable_webrtc_gateway
                && (settings.web_port != old_web_port
                    || new_bind_ip != old_bind_ip
                    || settings.web_tls_cert != old_settings.web_tls_cert
                    || settings.web_tls_key != old_settings.web_tls_key));

        let net_takes_old_admin = admin_port_changed
            && (settings.tcp_port == old_admin || settings.udp_port == old_admin);
        let web_takes_old_admin =
            admin_port_changed && settings.enable_webrtc_gateway && settings.web_port == old_admin;
        let net_takes_old_web = old_web_enabled
            && (settings.tcp_port == old_web_port || settings.udp_port == old_web_port);

        // If swapping old_web_port into TCP/UDP, release Web first before binding TCP/UDP.
        if net_takes_old_web {
            self.set_webrtc_gateway_enabled(false, &old_settings)
                .await?;
        }

        // Apply live TCP/UDP/mDNS rebind immediately (unless waiting for old_admin_port release).
        if tcp_or_udp_changed
            && !net_takes_old_admin
            && let Err(e) = self
                .rebind_network_listeners(
                    new_bind_ip,
                    settings.tcp_port,
                    settings.udp_port,
                    settings.enable_mdns,
                    settings.host_name.clone(),
                )
                .await
        {
            if net_takes_old_web {
                let _ = self.set_webrtc_gateway_enabled(true, &old_settings).await;
            }
            return Err(e);
        }

        // Apply live WebRTC portal enable/disable/rebind (with rollback if bind fails!).
        if (web_needs_rebind || net_takes_old_web) && !web_takes_old_admin {
            if settings.enable_webrtc_gateway {
                self.set_webrtc_gateway_enabled(false, &old_settings)
                    .await?;
                if let Err(e) = self.set_webrtc_gateway_enabled(true, &settings).await {
                    // Roll back network & old WebRTC listener on failure!
                    if tcp_or_udp_changed && !net_takes_old_admin {
                        let _ = self
                            .rebind_network_listeners(
                                old_bind_ip,
                                old_tcp,
                                old_udp,
                                old_settings.enable_mdns,
                                old_settings.host_name.clone(),
                            )
                            .await;
                    }
                    if old_web_enabled {
                        let _ = self.set_webrtc_gateway_enabled(true, &old_settings).await;
                    }
                    return Err(e);
                }
            } else {
                self.set_webrtc_gateway_enabled(false, &settings).await?;
            }
        }

        // Live toggle Virtual Display if requested (roll back network/WebRTC rebinds on failure).
        if let Some(want_vd) = patch.virtual_display_active
            && let Err(e) = self.set_virtual_display_active(want_vd, &settings)
        {
            if tcp_or_udp_changed && !net_takes_old_admin {
                let _ = self
                    .rebind_network_listeners(
                        old_bind_ip,
                        old_tcp,
                        old_udp,
                        old_settings.enable_mdns,
                        old_settings.host_name.clone(),
                    )
                    .await;
            }
            if (web_needs_rebind || net_takes_old_web) && !web_takes_old_admin {
                let _ = self
                    .set_webrtc_gateway_enabled(old_web_enabled, &old_settings)
                    .await;
            }
            return Err(e);
        }

        // Propagate pairing, encoder tuning, and autostart immediately
        self.state
            .pairing
            .lock()
            .unwrap()
            .set_require_pin_always(settings.require_pin_always);
        self.state
            .video_factory
            .update_encoder_tuning(settings.sw_encoder_tuning());
        if settings.autostart_enabled != old_settings.autostart_enabled
            || settings.start_minimized_tray != old_settings.start_minimized_tray
        {
            let auto_en = settings.autostart_enabled;
            let auto_min = settings.start_minimized_tray;
            let _ =
                tokio::task::spawn_blocking(move || sync_host_autostart(auto_en, auto_min)).await;
        }

        *self.state.settings.write().unwrap() = settings.clone();
        self.state
            .control_arbiter
            .enable_gamepads(settings.allow_gamepad);
        if let Err(e) = settings.save_atomic(&self.state.settings_path) {
            warn!(error = %e, path = %self.state.settings_path.display(), "Failed to persist host.toml");
        }

        if tcp_or_udp_changed || web_needs_rebind || admin_port_changed {
            self.state.audit_log.record(
                "port_rebound",
                "LocalAdmin",
                self.state.host_id.short_fingerprint(),
                "127.0.0.1",
                "Loopback",
                format!(
                    "bind={} tcp={} udp={} web={} admin={}",
                    settings.bind_ip,
                    settings.tcp_port,
                    settings.udp_port,
                    settings.web_port,
                    settings.admin_port
                ),
            );
        }

        let mut ov = self.overview().await;
        self.state.emit_admin_event(AdminSseEvent::Overview);
        let pending_admin = if admin_port_changed {
            let next_url = self.build_bootstrap_url_for_port(settings.admin_port, Some("settings"));
            ov.rebound_admin_port = Some(settings.admin_port);
            ov.rebound_bootstrap_url = Some(next_url);
            Some(PendingAdminRebind {
                new_admin_port: settings.admin_port,
                old_admin_port: old_admin,
                deferred_net_rebind: if net_takes_old_admin {
                    Some((
                        new_bind_ip,
                        settings.tcp_port,
                        settings.udp_port,
                        settings.enable_mdns,
                        settings.host_name.clone(),
                    ))
                } else {
                    None
                },
                deferred_web_rebind: if web_takes_old_admin {
                    Some(settings)
                } else {
                    None
                },
            })
        } else {
            None
        };

        Ok((ov, pending_admin))
    }

    async fn rebind_network_listeners(
        &self,
        bind_ip: IpAddr,
        tcp_port: u16,
        udp_port: u16,
        enable_mdns: bool,
        host_name: String,
    ) -> Result<(), HostError> {
        let tx = self.state.rebind_net_tx.read().unwrap().clone();
        if let Some(tx) = tx {
            let (reply_tx, reply_rx) = oneshot::channel();
            tx.send(NetworkRebindRequest {
                bind_ip,
                tcp_port,
                udp_port,
                enable_mdns,
                host_name,
                reply: reply_tx,
            })
            .map_err(|_| HostError::Config("network supervisor unavailable".into()))?;
            let (actual_tcp, actual_udp) = reply_rx
                .await
                .map_err(|_| HostError::Config("network rebind response dropped".into()))??;
            *self.state.bind_ip.write().unwrap() = bind_ip;
            *self.state.tcp_port.write().unwrap() = actual_tcp;
            *self.state.udp_port.write().unwrap() = actual_udp;
        } else {
            *self.state.bind_ip.write().unwrap() = bind_ip;
            *self.state.tcp_port.write().unwrap() = tcp_port;
            *self.state.udp_port.write().unwrap() = udp_port;
        }
        Ok(())
    }

    /// Execute loopback `127.0.0.1:<new_admin_port>` rebind AFTER HTTP `200 OK` has been flushed (Guardrail #1).
    pub(crate) fn execute_pending_admin_rebind(
        self,
        pending: PendingAdminRebind,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            let mut slot = self.state.admin_server_slot.lock().await;
            if let Some(old_srv) = slot.take() {
                old_srv.stop_without_removing_session();
            }
            // Give OS a brief tick to release old loopback socket before binding new port
            tokio::time::sleep(Duration::from_millis(25)).await;
            let new_bind = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), pending.new_admin_port);
            match start_admin_http_server(
                new_bind,
                self.state.admin_session_path.clone(),
                self.clone(),
            )
            .await
            {
                Ok(new_srv) => {
                    *slot = Some(new_srv);
                    drop(slot);
                    if let Some((bip, tp, up, mdns, hname)) = pending.deferred_net_rebind {
                        let _ = self
                            .rebind_network_listeners(bip, tp, up, mdns, hname)
                            .await;
                    }
                    if let Some(wsettings) = pending.deferred_web_rebind {
                        let _ = self.set_webrtc_gateway_enabled(false, &wsettings).await;
                        let _ = self.set_webrtc_gateway_enabled(true, &wsettings).await;
                    }
                    info!(
                        new_admin_port = pending.new_admin_port,
                        "Loopback /admin console rebound cleanly"
                    );
                }
                Err(e) => {
                    warn!(
                        error = %e,
                        new_admin_port = pending.new_admin_port,
                        old_admin_port = pending.old_admin_port,
                        "Failed to bind new /admin port; rolling back to previous loopback port"
                    );
                    let fallback =
                        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), pending.old_admin_port);
                    if let Ok(old_srv) = start_admin_http_server(
                        fallback,
                        self.state.admin_session_path.clone(),
                        self.clone(),
                    )
                    .await
                    {
                        *slot = Some(old_srv);
                    }
                    let mut s = self.state.settings.write().unwrap();
                    s.admin_port = pending.old_admin_port;
                    let _ = s.save_atomic(&self.state.settings_path);
                }
            }
        })
    }

    /// Generate and atomically persist (`0600`) a self-signed ECDSA P-256 HTTPS cert+key pair for the
    /// WebRTC Lite portal, configure `web_tls_cert`/`web_tls_key`, and rebind WebRTC live (`M-1`).
    pub async fn generate_self_signed_web_tls(
        &self,
    ) -> Result<(String, String, AdminOverviewResponse), HostError> {
        let (host_name, _web_port, _web_enabled, _web_is_https, candidate_addrs) =
            self.collect_pairing_context().await;
        let clean_host: String = host_name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        let mut san_names = vec!["localhost".to_owned()];
        if !clean_host.is_empty() {
            san_names.push(clean_host.clone());
            san_names.push(format!("{clean_host}.local"));
        }
        let mut san_ips = vec![
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
        ];
        for ip in candidate_addrs {
            if !san_ips.contains(&ip) {
                san_ips.push(ip);
            }
        }
        let (cert_pem, key_pem) =
            prismlink_net::generate_self_signed_web_tls_pem(&san_names, &san_ips)?;
        let base_dir = self
            .state
            .settings_path
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .to_path_buf();
        let cert_path = base_dir.join("web_tls_cert.pem");
        let key_path = base_dir.join("web_tls_key.pem");
        crate::atomic_write_secret(&cert_path, cert_pem.as_bytes())?;
        crate::atomic_write_secret(&key_path, key_pem.as_bytes())?;
        let cert_str = cert_path.to_string_lossy().into_owned();
        let key_str = key_path.to_string_lossy().into_owned();
        let patch = AdminSettingsPatch {
            web_tls_cert: Some(Some(cert_str.clone())),
            web_tls_key: Some(Some(key_str.clone())),
            ..Default::default()
        };
        let (overview, _pending) = self.update_settings_with_rebind(patch).await?;
        self.state.audit_log.record(
            "web_tls_generated",
            "LocalAdmin",
            self.state.host_id.short_fingerprint(),
            "127.0.0.1",
            "Loopback",
            format!("generated self-signed HTTPS cert at {cert_str}"),
        );
        Ok((cert_str, key_str, overview))
    }

    pub fn list_audit_log(&self, limit: usize) -> Vec<AuditLogEntry> {
        self.state.audit_log.list_recent(limit)
    }

    pub fn export_settings_json(&self) -> Result<String, HostError> {
        self.state.settings.read().unwrap().export_json()
    }

    pub async fn import_settings_json(
        &self,
        raw: &str,
    ) -> Result<AdminOverviewResponse, HostError> {
        let (ov, pending) = self.import_settings_json_with_rebind(raw, false).await?;
        if let Some(p) = pending {
            self.clone().execute_pending_admin_rebind(p).await;
        }
        Ok(ov)
    }

    /// Import a `PersistedHostSettings` JSON snapshot.
    ///
    /// Security boundary (`R2-H11`): By default (`allow_privileged_commands = false`), imported JSON
    /// NEVER injects arbitrary OS command hooks (`global_prep_cmd`, `global_undo_cmd`,
    /// `apps[*].{launch_cmd,prep_cmd,undo_cmd}`) or overrides TLS key/cert paths (`web_tls_cert`,
    /// `web_tls_key`); existing Host values are preserved unless explicitly opted in.
    pub(crate) async fn import_settings_json_with_rebind(
        &self,
        raw: &str,
        allow_privileged_commands: bool,
    ) -> Result<(AdminOverviewResponse, Option<PendingAdminRebind>), HostError> {
        let mut imported = PersistedHostSettings::import_json(raw)?;
        let existing = self.state.settings.read().unwrap().clone();
        if !allow_privileged_commands {
            // Safe-mode import: preserve ALL security-relevant policy, peripheral, autostart,
            // and port-binding fields from existing Host config; only apply safe tuning/UI values (M-6).
            for app in &mut imported.apps {
                if let Some(prev) = existing.apps.iter().find(|a| a.id == app.id) {
                    app.launch_cmd = prev.launch_cmd.clone();
                    app.prep_cmd = prev.prep_cmd.clone();
                    app.undo_cmd = prev.undo_cmd.clone();
                    app.working_dir = prev.working_dir.clone();
                } else {
                    app.launch_cmd = None;
                    app.prep_cmd = None;
                    app.undo_cmd = None;
                    app.working_dir = None;
                }
            }
            imported.autostart_enabled = existing.autostart_enabled;
            imported.bind_ip = existing.bind_ip.clone();
            imported.tcp_port = existing.tcp_port;
            imported.udp_port = existing.udp_port;
            imported.web_port = existing.web_port;
            imported.admin_port = existing.admin_port;
            imported.relay_server = existing.relay_server.clone();
            imported.require_pin_always = existing.require_pin_always;
            imported.require_session_approval = existing.require_session_approval;
            imported.skip_approval_for_paired = existing.skip_approval_for_paired;
            imported.persist_tailscale_whois_trust = existing.persist_tailscale_whois_trust;
            imported.allow_remote_power = existing.allow_remote_power;
            imported.enable_webrtc_gateway = existing.enable_webrtc_gateway;
            imported.lock_on_disconnect = existing.lock_on_disconnect;
            imported.auto_unlock_on_connect = existing.auto_unlock_on_connect;
            imported.privacy_lock_physical_input = existing.privacy_lock_physical_input;
            imported.max_concurrent_sessions = existing.max_concurrent_sessions;
            imported.control_mode = existing.control_mode.clone();
            imported.max_video_streams = existing.max_video_streams;
            imported.allow_control_handoff = existing.allow_control_handoff;
            imported.auto_promote_observer_on_disconnect =
                existing.auto_promote_observer_on_disconnect;
            imported.virtual_mic_enabled = existing.virtual_mic_enabled;
            imported.virtual_camera_enabled = existing.virtual_camera_enabled;
            imported.allow_keyboard_mouse = existing.allow_keyboard_mouse;
            imported.allow_gamepad = existing.allow_gamepad;
            imported.clipboard_enabled = existing.clipboard_enabled;
            imported.clipboard_direction = existing.clipboard_direction.clone();
            imported.file_transfer_enabled = existing.file_transfer_enabled;
            imported.file_save_dir = existing.file_save_dir.clone();
            imported.file_max_mb = existing.file_max_mb;
            imported.file_browser_enabled = existing.file_browser_enabled;
            imported.file_browser_root = existing.file_browser_root.clone();
            imported.allow_file_browser_delete = existing.allow_file_browser_delete;
        }
        let (global_prep_cmd, global_undo_cmd, web_tls_cert, web_tls_key) =
            if allow_privileged_commands {
                (
                    Some(imported.global_prep_cmd),
                    Some(imported.global_undo_cmd),
                    Some(imported.web_tls_cert),
                    Some(imported.web_tls_key),
                )
            } else {
                (None, None, None, None)
            };
        let patch = AdminSettingsPatch {
            host_name: Some(imported.host_name),
            ui_language: Some(imported.ui_language),
            log_level: Some(imported.log_level),
            autostart_enabled: Some(imported.autostart_enabled),
            start_minimized_tray: Some(imported.start_minimized_tray),
            bind_ip: Some(imported.bind_ip),
            tcp_port: Some(imported.tcp_port),
            udp_port: Some(imported.udp_port),
            web_port: Some(imported.web_port),
            admin_port: Some(imported.admin_port),
            enable_mdns: Some(imported.enable_mdns),
            enable_tailscale_discovery: Some(imported.enable_tailscale_discovery),
            relay_server: Some(imported.relay_server),
            relay_key: None,
            require_pin_always: Some(imported.require_pin_always),
            require_session_approval: Some(imported.require_session_approval),
            skip_approval_for_paired: Some(imported.skip_approval_for_paired),
            persist_tailscale_whois_trust: Some(imported.persist_tailscale_whois_trust),
            allow_remote_power: Some(imported.allow_remote_power),
            enable_webrtc_gateway: Some(imported.enable_webrtc_gateway),
            web_tls_cert,
            web_tls_key,
            max_bitrate_kbps: Some(imported.max_bitrate_kbps),
            fec_mode: Some(imported.fec_mode),
            fec_min_parity_percent: Some(imported.fec_min_parity_percent),
            link_profile_override: Some(imported.link_profile_override),
            mtu_override: Some(imported.mtu_override),
            wayland_backend: Some(imported.wayland_backend),
            selected_display_id: Some(imported.selected_display_id),
            virtual_display_enabled: Some(imported.virtual_display_enabled),
            virtual_display_width: Some(imported.virtual_display_width),
            virtual_display_height: Some(imported.virtual_display_height),
            virtual_display_refresh_hz: Some(imported.virtual_display_refresh_hz),
            virtual_display_hdr: Some(imported.virtual_display_hdr),
            forced_encoder: Some(imported.forced_encoder),
            sw_preset: Some(imported.sw_preset),
            sw_threads: Some(imported.sw_threads),
            sw_rate_control: Some(imported.sw_rate_control),
            sw_crf: Some(imported.sw_crf),
            sw_vbv_ms: Some(imported.sw_vbv_ms),
            hw_low_latency: Some(imported.hw_low_latency),
            static_frame_downclock: Some(imported.static_frame_downclock),
            lock_on_disconnect: Some(imported.lock_on_disconnect),
            auto_unlock_on_connect: Some(imported.auto_unlock_on_connect),
            privacy_black_screen: Some(imported.privacy_black_screen),
            privacy_lock_physical_input: Some(imported.privacy_lock_physical_input),
            max_concurrent_sessions: Some(imported.max_concurrent_sessions),
            control_mode: Some(imported.control_mode),
            max_video_streams: Some(imported.max_video_streams),
            allow_control_handoff: Some(imported.allow_control_handoff),
            auto_promote_observer_on_disconnect: Some(imported.auto_promote_observer_on_disconnect),
            preferred_audio_device: Some(imported.preferred_audio_device),
            mute_host_on_connect: Some(imported.mute_host_on_connect),
            virtual_mic_enabled: Some(imported.virtual_mic_enabled),
            virtual_camera_enabled: Some(imported.virtual_camera_enabled),
            allow_keyboard_mouse: Some(imported.allow_keyboard_mouse),
            allow_gamepad: Some(imported.allow_gamepad),
            gamepad_emulation: Some(imported.gamepad_emulation),
            clipboard_enabled: Some(imported.clipboard_enabled),
            clipboard_direction: Some(imported.clipboard_direction),
            clipboard_max_mb: Some(imported.clipboard_max_mb),
            file_transfer_enabled: Some(imported.file_transfer_enabled),
            file_save_dir: Some(imported.file_save_dir),
            file_max_mb: Some(imported.file_max_mb),
            file_rate_limit_mbps: Some(imported.file_rate_limit_mbps),
            file_browser_enabled: Some(imported.file_browser_enabled),
            file_browser_root: Some(imported.file_browser_root),
            allow_file_browser_delete: Some(imported.allow_file_browser_delete),
            notifications_enabled: Some(imported.notifications_enabled),
            notify_on_connect: Some(imported.notify_on_connect),
            notify_on_disconnect: Some(imported.notify_on_disconnect),
            notify_on_chat: Some(imported.notify_on_chat),
            notify_on_file_transfer: Some(imported.notify_on_file_transfer),
            global_prep_cmd,
            global_undo_cmd,
            apps: Some(imported.apps),
            virtual_display_active: None,
        };
        self.update_settings_with_rebind(patch).await
    }

    pub async fn reset_settings_default(&self) -> Result<AdminOverviewResponse, HostError> {
        let (ov, pending) = self.reset_settings_default_with_rebind().await?;
        if let Some(p) = pending {
            self.clone().execute_pending_admin_rebind(p).await;
        }
        Ok(ov)
    }

    pub(crate) async fn reset_settings_default_with_rebind(
        &self,
    ) -> Result<(AdminOverviewResponse, Option<PendingAdminRebind>), HostError> {
        let def = PersistedHostSettings::default();
        let json = def.export_json()?;
        // Resetting to defaults safely clears all optional hooks & TLS overrides to None.
        self.import_settings_json_with_rebind(&json, true).await
    }

    /// Initiate a rate-limited `Host -> Client` file push over `ChannelId::FileTransfer`.
    /// Offloads metadata check and single-pass SHA-256 hashing onto `spawn_blocking` (`R2-M11`).
    pub async fn send_file_to_active_session(
        &self,
        path: PathBuf,
        session_id: Option<&str>,
    ) -> Result<(String, String), HostError> {
        let (ft_enabled, max_bytes) = {
            let s = self.state.settings.read().unwrap();
            (
                s.file_transfer_enabled,
                u64::from(s.file_max_mb.clamp(1, 16_384)) * 1024 * 1024,
            )
        };
        if !ft_enabled {
            return Err(HostError::Config(
                "file transfer disabled by host policy".into(),
            ));
        }
        // Pin the recipient before hashing. A reconnect or a second session
        // during a large read must never redirect the operator's selection.
        let (target_sid, sender) = {
            let sessions = self.state.active_sessions.read().unwrap();
            let target = match session_id {
                Some(raw) => raw
                    .parse::<u64>()
                    .map_err(|_| HostError::Config("invalid session_id".into()))?,
                None if sessions.len() > 1 => {
                    return Err(HostError::Config(
                        "select a recipient when multiple sessions are active".into(),
                    ));
                }
                None => *sessions.keys().next().ok_or_else(|| {
                    HostError::Config("no active connected client session to receive file".into())
                })?,
            };
            let entry = sessions
                .get(&target)
                .ok_or_else(|| HostError::Config("selected file recipient disconnected".into()))?;
            if !entry.permissions_tx.borrow().can_file_transfer() {
                return Err(HostError::Config(
                    "file transfer disabled for this session".into(),
                ));
            }
            let sender = entry.file_send_tx.as_ref().ok_or_else(|| {
                HostError::Config("Web clients must download files from the remote browser".into())
            })?;
            if sender.is_closed() {
                return Err(HostError::Config("session file channel closed".into()));
            }
            (target, sender.clone())
        };
        let path_for_hash = path.clone();
        let (canon_path, total_bytes, digest) = tokio::task::spawn_blocking(move || {
            let sym_meta = std::fs::symlink_metadata(&path_for_hash).map_err(|_| {
                HostError::Config(format!("file not found: {}", path_for_hash.display()))
            })?;
            if sym_meta.file_type().is_symlink() || !sym_meta.is_file() {
                return Err(HostError::Config(format!(
                    "not a regular file: {}",
                    path_for_hash.display()
                )));
            }
            let canon = std::fs::canonicalize(&path_for_hash).map_err(|_| {
                HostError::Config(format!("file not found: {}", path_for_hash.display()))
            })?;
            if crate::FileBrowserService::is_sensitive_denied_path(&canon) {
                return Err(HostError::Config(
                    "refusing to send sensitive credential or configuration file".into(),
                ));
            }
            let meta = std::fs::metadata(&canon)
                .map_err(|_| HostError::Config(format!("file not found: {}", canon.display())))?;
            if !meta.is_file() {
                return Err(HostError::Config(format!(
                    "not a regular file: {}",
                    canon.display()
                )));
            }
            if meta.len() > max_bytes {
                return Err(HostError::Config(format!(
                    "file size {} exceeds host limit {} bytes",
                    meta.len(),
                    max_bytes
                )));
            }
            let digest = sha256_file(&canon)?;
            Ok::<(PathBuf, u64, [u8; 32]), HostError>((canon, meta.len(), digest))
        })
        .await
        .map_err(|e| HostError::Config(format!("file hash task failed: {e}")))??;
        let path = canon_path;

        let hex_sha: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        let settings = self.state.settings.read().unwrap();
        if !settings.file_transfer_enabled
            || total_bytes > u64::from(settings.file_max_mb.clamp(1, 16_384)) * 1024 * 1024
        {
            return Err(HostError::Config(
                "file transfer blocked by host policy".into(),
            ));
        }
        drop(settings);
        let sessions = self.state.active_sessions.read().unwrap();
        let entry = sessions
            .get(&target_sid)
            .filter(|entry| {
                entry
                    .file_send_tx
                    .as_ref()
                    .is_some_and(|current| current.same_channel(&sender))
            })
            .ok_or_else(|| HostError::Config("selected file recipient disconnected".into()))?;
        if !entry.permissions_tx.borrow().can_file_transfer() {
            return Err(HostError::Config(
                "file transfer disabled for this session".into(),
            ));
        }
        sender
            .send((path, total_bytes, digest))
            .map_err(|_| HostError::Config("session file channel closed".into()))?;
        Ok((target_sid.to_string(), hex_sha))
    }

    pub async fn set_webrtc_gateway_enabled(
        &self,
        enable: bool,
        settings: &PersistedHostSettings,
    ) -> Result<(), HostError> {
        let mut slot = self.state.webrtc_slot.lock().await;
        if !enable {
            self.state.dynamic_webrtc_hook.set_gateway(None);
            slot.gateway = None;
            if let Some(running) = slot.running.take() {
                running.stop();
                info!("Stopped built-in str0m WebRTC gateway via Admin/Tray");
            }
            return Ok(());
        }
        if slot.running.is_some() {
            return Ok(());
        }
        let weak_state = Arc::downgrade(&self.state);
        let weak_state_admin = Arc::downgrade(&self.state);
        let mut gw = Str0mWebRtcGateway::new(
            settings.host_name.clone(),
            self.state.platform_os,
            self.state.video_factory.clone(),
            self.state.input.clone(),
            if self.state.audio_enabled {
                Some(self.state.audio.clone())
            } else {
                None
            },
            self.state.clipboard.clone(),
            self.state.pairing.clone(),
        )
        .with_settings_provider(Arc::new(move || {
            weak_state
                .upgrade()
                .map(|s| s.settings.read().unwrap().clone())
                .unwrap_or_default()
        }))
        .with_admin_state(weak_state_admin)
        .with_privacy(self.state.privacy.read().unwrap().clone())
        .with_virtual_camera(self.state.virtual_camera.clone());
        if let Some(gp) = self.state.gamepad.read().unwrap().clone() {
            gw = gw.with_gamepad(gp);
        }
        let bind_addr = SocketAddr::new(self.bind_ip(), settings.web_port);
        let cert_path = settings.web_tls_cert.as_deref().map(std::path::Path::new);
        let key_path = settings.web_tls_key.as_deref().map(std::path::Path::new);
        let started = gw.start_http_server(bind_addr, cert_path, key_path).await?;
        self.state.dynamic_webrtc_hook.set_gateway(Some(gw.clone()));
        slot.gateway = Some(gw);
        slot.running = Some(started);
        info!(%bind_addr, "Started built-in str0m WebRTC gateway via Admin/Tray");
        Ok(())
    }

    pub fn set_virtual_display_active(
        &self,
        enable: bool,
        settings: &PersistedHostSettings,
    ) -> Result<(), HostError> {
        let mut active = self.state.active_virtual_display.lock().unwrap();
        if !enable {
            if let Some(vd) = active.take() {
                let _ = self
                    .state
                    .virtual_display
                    .destroy_virtual_display(vd.display.display_id);
                info!(
                    display_id = vd.display.display_id,
                    "Destroyed virtual display via Admin/Tray"
                );
            }
            return Ok(());
        }
        if active.is_some() {
            return Ok(());
        }
        if !self.state.virtual_display.is_supported() {
            return Err(HostError::Unsupported(
                "virtual display is not supported by the current host session".into(),
            ));
        }
        let created = self
            .state
            .virtual_display
            .create_virtual_display(VirtualDisplaySpec {
                width: settings.virtual_display_width,
                height: settings.virtual_display_height,
                refresh_mhz: settings.virtual_display_refresh_hz.saturating_mul(1000),
                hdr: settings.virtual_display_hdr,
            })?;
        info!(
            display_id = created.display.display_id,
            width = created.display.width,
            height = created.display.height,
            "Created virtual display via Admin/Tray"
        );
        *active = Some(created);
        Ok(())
    }
}

/// Handle to a running loopback-only `/admin` HTTP server.
pub struct RunningAdminServer {
    pub local_addr: SocketAddr,
    session_file_path: PathBuf,
    task: tokio::task::JoinHandle<()>,
}

impl RunningAdminServer {
    pub fn stop(mut self) {
        self.task.abort();
        let _ = std::fs::remove_file(&self.session_file_path);
        self.session_file_path.clear();
    }

    pub(crate) fn stop_without_removing_session(mut self) {
        self.task.abort();
        self.session_file_path.clear();
    }
}

impl Drop for RunningAdminServer {
    fn drop(&mut self) {
        self.task.abort();
        if !self.session_file_path.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&self.session_file_path);
        }
    }
}

/// Start the strictly loopback-only `127.0.0.1:<port>` `/admin` console server.
pub async fn start_admin_http_server(
    bind_addr: SocketAddr,
    session_file_path: PathBuf,
    handle: HostAdminHandle,
) -> Result<RunningAdminServer, HostError> {
    if !bind_addr.ip().is_loopback() {
        return Err(HostError::Config(format!(
            "refusing to bind /admin on non-loopback address {bind_addr}"
        )));
    }
    let listener = TcpListener::bind(bind_addr).await?;
    let local_addr = listener.local_addr()?;
    *handle.state.admin_port.write().unwrap() = local_addr.port();

    let state_file = AdminSessionStateFile {
        port: local_addr.port(),
        pid: std::process::id(),
        host_id: handle.state.host_id.to_string(),
        bearer_token: handle.state.bearer_token.clone(),
    };
    if let Err(e) = state_file.write_secure(&session_file_path) {
        warn!(error = %e, path = %session_file_path.display(), "Could not write 0600 admin_session.json");
    }

    info!(
        admin_url = %format!("http://127.0.0.1:{}/admin", local_addr.port()),
        "Local-only PrismLink Host /admin console listening (loopback isolated)"
    );

    let conn_sem = Arc::new(tokio::sync::Semaphore::new(32));
    let task = tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, peer_addr)) => {
                    if !peer_addr.ip().is_loopback() {
                        continue;
                    }
                    let Ok(permit) = conn_sem.clone().try_acquire_owned() else {
                        drop(stream);
                        continue;
                    };
                    let h = handle.clone();
                    let bound_port = local_addr.port();
                    tokio::spawn(async move {
                        let _permit = permit;
                        handle_admin_connection(stream, bound_port, h).await;
                    });
                }
                Err(e) => {
                    warn!(error = %e, "Admin HTTP accept error");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        }
    });

    Ok(RunningAdminServer {
        local_addr,
        session_file_path,
        task,
    })
}

async fn handle_admin_connection(mut stream: TcpStream, bound_port: u16, handle: HostAdminHandle) {
    const MAX_KEEPALIVE_REQS: usize = 64;
    let mut raw = Vec::with_capacity(4096);
    let mut chunk = [0u8; 2048];
    for req_idx in 0..MAX_KEEPALIVE_REQS {
        let idle_timeout = if req_idx == 0 {
            Duration::from_secs(5)
        } else {
            Duration::from_secs(15)
        };
        let deadline = tokio::time::Instant::now() + idle_timeout;
        let header_end = loop {
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            if raw.len() > 32 * 1024 {
                let _ =
                    write_response(&mut stream, 431, "text/plain", b"Headers Too Large", &[]).await;
                return;
            }
            let Ok(n) = tokio::time::timeout_at(deadline, stream.read(&mut chunk))
                .await
                .unwrap_or(Ok(0))
            else {
                return;
            };
            if n == 0 {
                return;
            }
            raw.extend_from_slice(&chunk[..n]);
        };

        let head_str = String::from_utf8_lossy(&raw[..header_end]).into_owned();
        let mut lines = head_str.lines();
        let Some(req_line) = lines.next() else {
            return;
        };
        let mut parts = req_line.split_whitespace();
        let method = parts.next().unwrap_or("").to_owned();
        let raw_target = parts.next().unwrap_or("/").to_owned();

        let mut headers: HashMap<String, String> = HashMap::new();
        let mut content_length: usize = 0;
        for line in lines {
            if let Some((k, v)) = line.split_once(':') {
                let key = k.trim().to_ascii_lowercase();
                let val = v.trim().to_owned();
                // Reject Transfer-Encoding and duplicate security-sensitive headers (fixes M-3 smuggling).
                if key == "transfer-encoding" {
                    let _ = write_response(
                        &mut stream,
                        400,
                        "application/json",
                        br#"{"error":"transfer_encoding_unsupported"}"#,
                        &[],
                    )
                    .await;
                    return;
                }
                if matches!(
                    key.as_str(),
                    "host" | "origin" | "content-length" | "sec-fetch-site"
                ) && headers.contains_key(&key)
                {
                    let _ = write_response(
                        &mut stream,
                        400,
                        "application/json",
                        br#"{"error":"duplicate_sensitive_header"}"#,
                        &[],
                    )
                    .await;
                    return;
                }
                if key == "content-length" {
                    let Ok(parsed_len) = val.parse::<usize>() else {
                        let _ = write_response(
                            &mut stream,
                            400,
                            "application/json",
                            br#"{"error":"invalid_content_length"}"#,
                            &[],
                        )
                        .await;
                        return;
                    };
                    content_length = parsed_len;
                }
                headers.insert(key, val);
            }
        }

        // 1. Mandatory Host header guard on ALL routes (defeats DNS Rebinding).
        let host_header = headers.get("host").map(String::as_str).unwrap_or("");
        if !is_valid_loopback_host(host_header, bound_port) {
            let _ = write_response(
                &mut stream,
                403,
                "application/json",
                br#"{"error":"forbidden_host_header"}"#,
                &[],
            )
            .await;
            return;
        }

        if content_length > 128 * 1024 {
            let _ = write_response(&mut stream, 413, "text/plain", b"Payload Too Large", &[]).await;
            return;
        }

        let body_start = header_end + 4;
        let body_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while raw.len() < body_start + content_length {
            let Ok(n) = tokio::time::timeout_at(body_deadline, stream.read(&mut chunk))
                .await
                .unwrap_or(Ok(0))
            else {
                return;
            };
            if n == 0 {
                break;
            }
            raw.extend_from_slice(&chunk[..n]);
        }
        if raw.len() < body_start + content_length {
            return;
        }
        let body = raw[body_start..body_start + content_length].to_vec();
        raw.drain(..body_start + content_length);

        let keep_alive = req_idx + 1 < MAX_KEEPALIVE_REQS
            && headers
                .get("connection")
                .map(|v| v.to_ascii_lowercase())
                .is_some_and(|v| v.contains("keep-alive") && !v.contains("close"));

        let (path, query) = match raw_target.split_once('?') {
            Some((p, q)) => (p, Some(q)),
            None => (raw_target.as_str(), None),
        };

        // 2. Non-API entry & Vite static assets: ONLY Host-header checked (NO Cookie required,
        //    preventing Path=/admin from causing 401 white screens on /assets/* chunks!).
        if method == "GET" && (path == "/" || path == "/admin" || path == "/admin/") {
            if let Some(q) = query
                && let Some(token) = extract_query_param(q, "token")
            {
                if handle.consume_bootstrap_token(&token) {
                    let next_frag = extract_query_param(q, "next")
                        .as_deref()
                        .and_then(sanitize_next_section)
                        .map(|s| format!("#{s}"))
                        .unwrap_or_default();
                    let location = format!("Location: /admin{next_frag}");
                    let cookie = format!(
                        "Set-Cookie: pl_admin={}; HttpOnly; SameSite=Strict; Path=/admin",
                        handle.state.cookie_token
                    );
                    if write_response_conn(
                        &mut stream,
                        302,
                        "text/plain",
                        b"",
                        &[&location, &cookie],
                        keep_alive,
                    )
                    .await
                    .is_err()
                        || !keep_alive
                    {
                        return;
                    }
                    continue;
                } else {
                    let _ = write_response(
                        &mut stream,
                        401,
                        "application/json",
                        br#"{"error":"invalid_or_expired_bootstrap_token"}"#,
                        &[],
                    )
                    .await;
                    return;
                }
            }
            if path == "/" {
                if write_response_conn(
                    &mut stream,
                    302,
                    "text/plain",
                    b"",
                    &["Location: /admin"],
                    keep_alive,
                )
                .await
                .is_err()
                    || !keep_alive
                {
                    return;
                }
                continue;
            }
            let res = if let Some((asset, mime)) = load_embedded_asset("index.html") {
                write_response_conn(&mut stream, 200, mime, &asset, &[], keep_alive).await
            } else {
                write_response_conn(
                    &mut stream,
                    404,
                    "text/plain",
                    b"Not Found",
                    &[],
                    keep_alive,
                )
                .await
            };
            if res.is_err() || !keep_alive {
                return;
            }
            continue;
        }

        if method == "GET" && !path.starts_with("/admin/api/") {
            let res = if let Some((asset, mime)) = load_embedded_asset(path) {
                write_response_conn(&mut stream, 200, mime, &asset, &[], keep_alive).await
            } else {
                write_response_conn(
                    &mut stream,
                    404,
                    "text/plain",
                    b"Not Found",
                    &[],
                    keep_alive,
                )
                .await
            };
            if res.is_err() || !keep_alive {
                return;
            }
            continue;
        }

        // 3. All `/admin/api/*` endpoints require Bearer OR HttpOnly Cookie authentication.
        let auth_kind = authenticate_api_request(&headers, &handle.state);
        let Some(auth_kind) = auth_kind else {
            let _ = write_response(
                &mut stream,
                401,
                "application/json",
                br#"{"error":"admin_auth_required"}"#,
                &[],
            )
            .await;
            return;
        };

        // 4. Write-method CSRF defense (Origin + Sec-Fetch-Site) for Cookie-authenticated requests.
        let is_write = matches!(method.as_str(), "POST" | "PATCH" | "DELETE" | "PUT");
        if is_write && !verify_write_csrf(&headers, bound_port, auth_kind) {
            let _ = write_response(
                &mut stream,
                403,
                "application/json",
                br#"{"error":"csrf_origin_rejected"}"#,
                &[],
            )
            .await;
            return;
        }

        // 5. Route `/admin/api/*`
        let body = body.as_slice();
        let mut force_close = false;
        let write_res = match (method.as_str(), path) {
            ("GET", "/admin/api/events") => {
                serve_admin_sse_stream(stream, handle).await;
                return;
            }
            ("GET", "/admin/api/access") => {
                let json = serde_json::to_vec(&serde_json::json!({
                    "pending_approvals": handle.list_pending_approvals(),
                    "active_sessions": handle.active_sessions(),
                    "pairing_attempts": handle.pairing_attempts(),
                }))
                .unwrap_or_default();
                write_response_conn(&mut stream, 200, "application/json", &json, &[], keep_alive)
                    .await
            }
            ("GET", "/admin/api/overview") => {
                let overview = handle.overview().await;
                let json = serde_json::to_vec(&overview).unwrap_or_default();
                write_response_conn(&mut stream, 200, "application/json", &json, &[], keep_alive)
                    .await
            }
            ("GET", "/admin/api/pin") => {
                let status = handle.pin_status().await;
                let json = serde_json::to_vec(&status).unwrap_or_default();
                write_response_conn(&mut stream, 200, "application/json", &json, &[], keep_alive)
                    .await
            }
            ("POST", "/admin/api/pin") => {
                let status = handle.issue_pin().await;
                handle.state.emit_admin_event(AdminSseEvent::PinStatus);
                let json = serde_json::to_vec(&status).unwrap_or_default();
                write_response_conn(&mut stream, 200, "application/json", &json, &[], keep_alive)
                    .await
            }
            ("GET", "/admin/api/devices") => {
                let devices = handle.list_devices();
                let json = serde_json::to_vec(&devices).unwrap_or_default();
                write_response_conn(&mut stream, 200, "application/json", &json, &[], keep_alive)
                    .await
            }
            ("PATCH", p) if p.starts_with("/admin/api/devices/") => {
                let id = p.trim_start_matches("/admin/api/devices/");
                match serde_json::from_slice::<AuthorizedClientPolicyPatch>(body) {
                    Err(e) => {
                        let json = serde_json::json!({ "error": format!("invalid device patch json: {e}") })
                            .to_string();
                        write_response_conn(
                            &mut stream,
                            400,
                            "application/json",
                            json.as_bytes(),
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                    Ok(patch) => match handle.update_device_policy(id, patch) {
                        Ok(Some(dev)) => {
                            let json = serde_json::to_vec(&dev).unwrap_or_default();
                            write_response_conn(
                                &mut stream,
                                200,
                                "application/json",
                                &json,
                                &[],
                                keep_alive,
                            )
                            .await
                        }
                        Ok(None) => {
                            let json =
                                serde_json::json!({ "error": "device not found" }).to_string();
                            write_response_conn(
                                &mut stream,
                                404,
                                "application/json",
                                json.as_bytes(),
                                &[],
                                keep_alive,
                            )
                            .await
                        }
                        Err(e) => {
                            let json = serde_json::json!({ "error": e.to_string() }).to_string();
                            write_response_conn(
                                &mut stream,
                                400,
                                "application/json",
                                json.as_bytes(),
                                &[],
                                keep_alive,
                            )
                            .await
                        }
                    },
                }
            }
            ("DELETE", p) if p.starts_with("/admin/api/devices/") => {
                let id = p.trim_start_matches("/admin/api/devices/");
                match handle.revoke_device(id) {
                    Ok(removed) => {
                        let json = serde_json::json!({ "removed": removed }).to_string();
                        write_response_conn(
                            &mut stream,
                            200,
                            "application/json",
                            json.as_bytes(),
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                    Err(e) => {
                        let json = serde_json::json!({ "error": e.to_string() }).to_string();
                        write_response_conn(
                            &mut stream,
                            400,
                            "application/json",
                            json.as_bytes(),
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                }
            }
            ("POST", "/admin/api/password") => {
                // Strict schema validation: malformed JSON, missing `"password"`, or wrong value types
                // MUST return 400 rather than silently clearing the configured unattended password (L-1).
                let parsed_pw: Result<Option<String>, &'static str> =
                    match serde_json::from_slice::<serde_json::Value>(body) {
                        Ok(serde_json::Value::Object(map)) => {
                            if map.len() != 1 || !map.contains_key("password") {
                                Err("request body must be {\"password\": string | null}")
                            } else {
                                match map.get("password") {
                                    Some(serde_json::Value::Null) => Ok(None),
                                    Some(serde_json::Value::String(s)) => Ok(Some(s.clone())),
                                    _ => Err("password field must be a string or null"),
                                }
                            }
                        }
                        _ => Err("malformed JSON body for /admin/api/password"),
                    };
                match parsed_pw {
                    Err(msg) => {
                        let json = serde_json::json!({ "error": msg }).to_string();
                        write_response_conn(
                            &mut stream,
                            400,
                            "application/json",
                            json.as_bytes(),
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                    Ok(pw) => match handle.set_unattended_password(pw).await {
                        Ok(ov) => {
                            handle.state.emit_admin_event(AdminSseEvent::Overview);
                            let json = serde_json::to_vec(&ov).unwrap_or_default();
                            write_response_conn(
                                &mut stream,
                                200,
                                "application/json",
                                &json,
                                &[],
                                keep_alive,
                            )
                            .await
                        }
                        Err(e) => {
                            let json = serde_json::json!({ "error": e.to_string() }).to_string();
                            write_response_conn(
                                &mut stream,
                                400,
                                "application/json",
                                json.as_bytes(),
                                &[],
                                keep_alive,
                            )
                            .await
                        }
                    },
                }
            }
            ("GET", "/admin/api/approvals") => {
                let list = handle.list_pending_approvals();
                let json = serde_json::to_vec(&list).unwrap_or_default();
                write_response_conn(&mut stream, 200, "application/json", &json, &[], keep_alive)
                    .await
            }
            ("POST", p) if p.starts_with("/admin/api/approvals/") && p.ends_with("/decide") => {
                let req_id = p
                    .trim_start_matches("/admin/api/approvals/")
                    .trim_end_matches("/decide");
                let parsed = serde_json::from_slice::<serde_json::Value>(body).unwrap_or_default();
                let action = if let Some(dec) = parsed.get("decision").and_then(|v| v.as_str()) {
                    dec
                } else if parsed.get("accepted").and_then(|v| v.as_bool()) == Some(true) {
                    if parsed.get("view_only").and_then(|v| v.as_bool()) == Some(true) {
                        "view_only"
                    } else {
                        "accept"
                    }
                } else {
                    "reject"
                };
                let decision = match action {
                    "accept" => {
                        let perms = parsed
                            .get("permissions")
                            .and_then(|v| {
                                serde_json::from_value::<SessionPermissions>(v.clone()).ok()
                            })
                            .unwrap_or_default();
                        ApprovalDecision::Accept(perms)
                    }
                    "view_only" => ApprovalDecision::Accept(SessionPermissions::view_only_preset()),
                    _ => {
                        let reason = parsed
                            .get("reason")
                            .and_then(|v| v.as_str())
                            .unwrap_or("denied by host operator")
                            .to_owned();
                        ApprovalDecision::Reject(reason)
                    }
                };
                let decided = handle.decide_pending_approval(req_id, decision);
                let status = if decided { 200 } else { 404 };
                let json = serde_json::json!({ "decided": decided }).to_string();
                write_response_conn(
                    &mut stream,
                    status,
                    "application/json",
                    json.as_bytes(),
                    &[],
                    keep_alive,
                )
                .await
            }
            ("GET", "/admin/api/update-check") => {
                let include_prerelease = query
                    .and_then(|q| extract_query_param(q, "include_prerelease"))
                    .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
                let mode = query
                    .and_then(|q| extract_query_param(q, "mode"))
                    .unwrap_or_else(|| "manual".to_owned());
                let res = prismlink_net::check_github_app_update(
                    env!("CARGO_PKG_VERSION"),
                    &mode,
                    include_prerelease,
                )
                .await;
                let json = serde_json::to_vec(&res).unwrap_or_default();
                write_response_conn(&mut stream, 200, "application/json", &json, &[], keep_alive)
                    .await
            }
            ("POST", p)
                if p.starts_with("/admin/api/sessions/") && p.ends_with("/grant-control") =>
            {
                let sid = p
                    .trim_start_matches("/admin/api/sessions/")
                    .trim_end_matches("/grant-control");
                match handle.grant_control_to_session(sid) {
                    Ok(()) => {
                        handle.state.emit_admin_event(AdminSseEvent::Overview);
                        let json =
                            serde_json::json!({ "granted": true, "session_id": sid }).to_string();
                        write_response_conn(
                            &mut stream,
                            200,
                            "application/json",
                            json.as_bytes(),
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                    Err(e) => {
                        let json = serde_json::json!({ "error": e }).to_string();
                        write_response_conn(
                            &mut stream,
                            404,
                            "application/json",
                            json.as_bytes(),
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                }
            }
            ("PATCH", p)
                if p.starts_with("/admin/api/sessions/") && p.ends_with("/permissions") =>
            {
                let sid = p
                    .trim_start_matches("/admin/api/sessions/")
                    .trim_end_matches("/permissions");
                match serde_json::from_slice::<serde_json::Value>(body) {
                    Ok(patch) if patch.is_object() => {
                        match handle.patch_session_permissions(sid, &patch) {
                            Some(perms) => {
                                let json =
                                    serde_json::json!({ "updated": true, "permissions": perms })
                                        .to_string();
                                write_response_conn(
                                    &mut stream,
                                    200,
                                    "application/json",
                                    json.as_bytes(),
                                    &[],
                                    keep_alive,
                                )
                                .await
                            }
                            None => {
                                let json = serde_json::json!({ "updated": false }).to_string();
                                write_response_conn(
                                    &mut stream,
                                    404,
                                    "application/json",
                                    json.as_bytes(),
                                    &[],
                                    keep_alive,
                                )
                                .await
                            }
                        }
                    }
                    Ok(_) => {
                        write_response_conn(
                            &mut stream,
                            400,
                            "application/json",
                            br#"{"error":"expected_json_object"}"#,
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                    Err(e) => {
                        let json =
                            serde_json::json!({ "error": format!("bad_json: {e}") }).to_string();
                        write_response_conn(
                            &mut stream,
                            400,
                            "application/json",
                            json.as_bytes(),
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                }
            }
            ("POST", p) if p.starts_with("/admin/api/sessions/") && p.ends_with("/disconnect") => {
                let sid = p
                    .trim_start_matches("/admin/api/sessions/")
                    .trim_end_matches("/disconnect");
                let disconnected = if sid == "all" {
                    handle.disconnect_all_sessions() > 0
                } else {
                    handle.disconnect_session(sid)
                };
                if disconnected {
                    handle.state.emit_admin_event(AdminSseEvent::Overview);
                }
                let json = serde_json::json!({ "disconnected": disconnected }).to_string();
                write_response_conn(
                    &mut stream,
                    200,
                    "application/json",
                    json.as_bytes(),
                    &[],
                    keep_alive,
                )
                .await
            }
            ("GET", "/admin/api/chat") => {
                let snap = handle.list_room_chat();
                let json = serde_json::to_vec(&snap).unwrap_or_default();
                write_response_conn(&mut stream, 200, "application/json", &json, &[], keep_alive)
                    .await
            }
            ("POST", "/admin/api/chat") => {
                let text = serde_json::from_slice::<serde_json::Value>(body)
                    .ok()
                    .and_then(|v| v.get("text").and_then(|s| s.as_str()).map(str::to_owned))
                    .unwrap_or_default();
                match handle.send_room_chat(&text) {
                    Ok(entry) => {
                        let json = serde_json::to_vec(&entry).unwrap_or_default();
                        write_response_conn(
                            &mut stream,
                            200,
                            "application/json",
                            &json,
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                    Err(e) => {
                        let json = serde_json::json!({ "error": e.to_string() }).to_string();
                        write_response_conn(
                            &mut stream,
                            400,
                            "application/json",
                            json.as_bytes(),
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                }
            }
            ("DELETE", "/admin/api/chat") => {
                let cleared = handle.clear_room_chat();
                let json = serde_json::json!({ "cleared": cleared }).to_string();
                write_response_conn(
                    &mut stream,
                    200,
                    "application/json",
                    json.as_bytes(),
                    &[],
                    keep_alive,
                )
                .await
            }
            ("GET", p) if p.starts_with("/admin/api/sessions/") && p.ends_with("/chat") => {
                let sid = p
                    .trim_start_matches("/admin/api/sessions/")
                    .trim_end_matches("/chat");
                match handle.list_session_chat(sid) {
                    Some(messages) => {
                        let json = serde_json::to_vec(&messages).unwrap_or_default();
                        write_response_conn(
                            &mut stream,
                            200,
                            "application/json",
                            &json,
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                    None => {
                        write_response_conn(
                            &mut stream,
                            404,
                            "application/json",
                            br#"{"error":"session_not_found"}"#,
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                }
            }
            ("POST", p) if p.starts_with("/admin/api/sessions/") && p.ends_with("/chat") => {
                let sid = p
                    .trim_start_matches("/admin/api/sessions/")
                    .trim_end_matches("/chat");
                let text = serde_json::from_slice::<serde_json::Value>(body)
                    .ok()
                    .and_then(|v| v.get("text").and_then(|s| s.as_str()).map(str::to_owned))
                    .unwrap_or_default();
                match handle.send_session_chat(sid, &text) {
                    Ok(entry) => {
                        let json = serde_json::to_vec(&entry).unwrap_or_default();
                        write_response_conn(
                            &mut stream,
                            200,
                            "application/json",
                            &json,
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                    Err(e) => {
                        let status = if e.to_string().contains("not found") {
                            404
                        } else {
                            400
                        };
                        let json = serde_json::json!({ "error": e.to_string() }).to_string();
                        write_response_conn(
                            &mut stream,
                            status,
                            "application/json",
                            json.as_bytes(),
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                }
            }
            ("GET", "/admin/api/health") => {
                let report = handle.health_report().await;
                let json = serde_json::to_vec(&report).unwrap_or_default();
                write_response_conn(&mut stream, 200, "application/json", &json, &[], keep_alive)
                    .await
            }
            ("GET", "/admin/api/audit") => {
                let logs = handle.list_audit_log(100);
                let json = serde_json::to_vec(&logs).unwrap_or_default();
                write_response_conn(&mut stream, 200, "application/json", &json, &[], keep_alive)
                    .await
            }
            ("GET", "/admin/api/displays") => {
                let displays = handle
                    .state
                    .video_factory
                    .probe_displays()
                    .unwrap_or_default();
                let json = serde_json::to_vec(&displays).unwrap_or_default();
                write_response_conn(&mut stream, 200, "application/json", &json, &[], keep_alive)
                    .await
            }
            ("GET", "/admin/api/audio-devices") => {
                let json = serde_json::json!({
                    "outputs": handle.state.audio.list_output_devices(),
                    "inputs": handle.state.audio.list_input_devices(),
                })
                .to_string();
                write_response_conn(
                    &mut stream,
                    200,
                    "application/json",
                    json.as_bytes(),
                    &[],
                    keep_alive,
                )
                .await
            }
            ("GET", "/admin/api/config/export") => match handle.export_settings_json() {
                Ok(json) => {
                    write_response_conn(
                        &mut stream,
                        200,
                        "application/json",
                        json.as_bytes(),
                        &[],
                        keep_alive,
                    )
                    .await
                }
                Err(e) => {
                    let json = serde_json::json!({ "error": e.to_string() }).to_string();
                    write_response_conn(
                        &mut stream,
                        500,
                        "application/json",
                        json.as_bytes(),
                        &[],
                        keep_alive,
                    )
                    .await
                }
            },
            ("POST", "/admin/api/config/import") => {
                let raw_str = String::from_utf8_lossy(body);
                let allow_priv = query
                    .and_then(|q| extract_query_param(q, "allow_privileged_commands"))
                    .is_some_and(|v| v == "true" || v == "1");
                match handle
                    .import_settings_json_with_rebind(&raw_str, allow_priv)
                    .await
                {
                    Ok((ov, pending_admin)) => {
                        let json = serde_json::to_vec(&ov).unwrap_or_default();
                        let r =
                            write_response(&mut stream, 200, "application/json", &json, &[]).await;
                        let _ = stream.shutdown().await;
                        force_close = true;
                        if let Some(pending) = pending_admin {
                            let h = handle.clone();
                            tokio::spawn(async move {
                                h.execute_pending_admin_rebind(pending).await;
                            });
                        }
                        r
                    }
                    Err(e) => {
                        let status = if e.to_string().contains("port") {
                            409
                        } else {
                            400
                        };
                        let json = serde_json::json!({ "error": e.to_string() }).to_string();
                        write_response_conn(
                            &mut stream,
                            status,
                            "application/json",
                            json.as_bytes(),
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                }
            }
            ("POST", "/admin/api/config/reset") => {
                match handle.reset_settings_default_with_rebind().await {
                    Ok((ov, pending_admin)) => {
                        let json = serde_json::to_vec(&ov).unwrap_or_default();
                        let r =
                            write_response(&mut stream, 200, "application/json", &json, &[]).await;
                        let _ = stream.shutdown().await;
                        force_close = true;
                        if let Some(pending) = pending_admin {
                            let h = handle.clone();
                            tokio::spawn(async move {
                                h.execute_pending_admin_rebind(pending).await;
                            });
                        }
                        r
                    }
                    Err(e) => {
                        let json = serde_json::json!({ "error": e.to_string() }).to_string();
                        write_response_conn(
                            &mut stream,
                            409,
                            "application/json",
                            json.as_bytes(),
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                }
            }
            ("POST", "/admin/api/files/send") => {
                let parsed = serde_json::from_slice::<serde_json::Value>(body).ok();
                let path_opt = parsed
                    .as_ref()
                    .and_then(|v| v.get("path").and_then(|s| s.as_str()))
                    .map(PathBuf::from);
                let session_opt = parsed
                    .as_ref()
                    .and_then(|v| v.get("session_id").and_then(|s| s.as_str()));
                match path_opt {
                    Some(path) => match handle.send_file_to_active_session(path, session_opt).await
                    {
                        Ok((sid, sha256)) => {
                            let json = serde_json::json!({
                                "transfer_started": true,
                                "session_id": sid,
                                "sha256": sha256,
                            })
                            .to_string();
                            write_response_conn(
                                &mut stream,
                                200,
                                "application/json",
                                json.as_bytes(),
                                &[],
                                keep_alive,
                            )
                            .await
                        }
                        Err(e) => {
                            let json = serde_json::json!({ "error": e.to_string() }).to_string();
                            write_response_conn(
                                &mut stream,
                                400,
                                "application/json",
                                json.as_bytes(),
                                &[],
                                keep_alive,
                            )
                            .await
                        }
                    },
                    None => {
                        write_response_conn(
                            &mut stream,
                            400,
                            "application/json",
                            br#"{"error":"missing path"}"#,
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                }
            }
            ("PATCH", "/admin/api/settings") => {
                match serde_json::from_slice::<AdminSettingsPatch>(body) {
                    Ok(patch) => match handle.update_settings_with_rebind(patch).await {
                        Ok((overview, pending_admin)) => {
                            let json = serde_json::to_vec(&overview).unwrap_or_default();
                            let r =
                                write_response(&mut stream, 200, "application/json", &json, &[])
                                    .await;
                            // Guardrail #1: Flush and half-close socket cleanly BEFORE rebinding 127.0.0.1:<admin_port>
                            let _ = stream.shutdown().await;
                            force_close = true;
                            if let Some(pending) = pending_admin {
                                let h = handle.clone();
                                tokio::spawn(async move {
                                    h.execute_pending_admin_rebind(pending).await;
                                });
                            }
                            r
                        }
                        Err(e) => {
                            let msg = e.to_string();
                            let status = if msg.contains("port")
                                || msg.contains("in use")
                                || msg.contains("conflict")
                            {
                                409
                            } else {
                                400
                            };
                            let json = serde_json::json!({ "error": msg }).to_string();
                            write_response_conn(
                                &mut stream,
                                status,
                                "application/json",
                                json.as_bytes(),
                                &[],
                                keep_alive,
                            )
                            .await
                        }
                    },
                    Err(e) => {
                        let json =
                            serde_json::json!({ "error": format!("bad_json: {e}") }).to_string();
                        write_response_conn(
                            &mut stream,
                            400,
                            "application/json",
                            json.as_bytes(),
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                }
            }
            ("POST", "/admin/api/web-tls/generate-self-signed") => {
                match handle.generate_self_signed_web_tls().await {
                    Ok((cert_path, key_path, overview)) => {
                        let json = serde_json::json!({
                            "ok": true,
                            "cert_path": cert_path,
                            "key_path": key_path,
                            "web_is_https": overview.web_is_https,
                            "overview": overview,
                        })
                        .to_string();
                        write_response_conn(
                            &mut stream,
                            200,
                            "application/json",
                            json.as_bytes(),
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                    Err(e) => {
                        let json = serde_json::json!({ "error": e.to_string() }).to_string();
                        write_response_conn(
                            &mut stream,
                            400,
                            "application/json",
                            json.as_bytes(),
                            &[],
                            keep_alive,
                        )
                        .await
                    }
                }
            }
            ("POST", "/admin/api/bootstrap") if matches!(auth_kind, ApiAuthKind::Bearer) => {
                let next_sec = serde_json::from_slice::<serde_json::Value>(body)
                    .ok()
                    .and_then(|v| v.get("next").and_then(|s| s.as_str()).map(str::to_owned));
                let url = handle.build_tray_admin_url(next_sec.as_deref());
                let json = serde_json::json!({ "url": url }).to_string();
                write_response_conn(
                    &mut stream,
                    200,
                    "application/json",
                    json.as_bytes(),
                    &[],
                    keep_alive,
                )
                .await
            }
            ("POST", "/admin/api/shutdown") => {
                force_close = true;
                let r = write_response(
                    &mut stream,
                    200,
                    "application/json",
                    br#"{"shutting_down":true}"#,
                    &[],
                )
                .await;
                handle.request_shutdown();
                r
            }
            _ => {
                write_response_conn(
                    &mut stream,
                    404,
                    "application/json",
                    br#"{"error":"not_found"}"#,
                    &[],
                    keep_alive,
                )
                .await
            }
        };
        if write_res.is_err() || force_close || !keep_alive {
            break;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ApiAuthKind {
    Bearer,
    Cookie,
}

fn authenticate_api_request(
    headers: &HashMap<String, String>,
    state: &HostAdminState,
) -> Option<ApiAuthKind> {
    if let Some(auth) = headers.get("authorization")
        && let Some(token) = auth
            .strip_prefix("Bearer ")
            .or_else(|| auth.strip_prefix("bearer "))
        && constant_time_eq_bytes(token.trim().as_bytes(), state.bearer_token.as_bytes())
    {
        return Some(ApiAuthKind::Bearer);
    }
    if let Some(cookie_hdr) = headers.get("cookie") {
        for part in cookie_hdr.split(';') {
            if let Some((k, v)) = part.trim().split_once('=')
                && k.trim() == "pl_admin"
                && constant_time_eq_bytes(v.trim().as_bytes(), state.cookie_token.as_bytes())
            {
                return Some(ApiAuthKind::Cookie);
            }
        }
    }
    None
}

fn is_valid_loopback_host(host: &str, bound_port: u16) -> bool {
    let h = host.trim().to_ascii_lowercase();
    h == format!("127.0.0.1:{bound_port}")
        || h == format!("localhost:{bound_port}")
        || h == format!("[::1]:{bound_port}")
}

fn verify_write_csrf(
    headers: &HashMap<String, String>,
    bound_port: u16,
    auth_kind: ApiAuthKind,
) -> bool {
    // Reject cross-site browser requests regardless of auth mechanism.
    if let Some(origin) = headers.get("origin") {
        let o = origin.trim().to_ascii_lowercase();
        let allowed = o == format!("http://127.0.0.1:{bound_port}")
            || o == format!("http://localhost:{bound_port}")
            || o == format!("http://[::1]:{bound_port}");
        if !allowed {
            return false;
        }
    }
    if let Some(sfs) = headers.get("sec-fetch-site") {
        let s = sfs.trim().to_ascii_lowercase();
        if s != "same-origin" && s != "none" {
            return false;
        }
    }
    // For Cookie-authenticated write requests, require at least one of Origin or Sec-Fetch-Site
    // (modern browsers always send Origin on POST/PATCH/DELETE).
    !(auth_kind == ApiAuthKind::Cookie
        && !headers.contains_key("origin")
        && !headers.contains_key("sec-fetch-site"))
}

fn sanitize_next_section(next: &str) -> Option<&'static str> {
    match next.trim() {
        "pair" => Some("pair"),
        "devices" => Some("devices"),
        "health" => Some("health"),
        "media" => Some("media"),
        "settings" => Some("settings"),
        _ => None,
    }
}

fn extract_query_param(query: &str, key: &str) -> Option<String> {
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == key
        {
            return Some(v.to_owned());
        }
    }
    None
}

fn enrich_health_item(raw: &PlatformHealthItem) -> AdminHealthItem {
    let (title, fix_guide, fix_command) = match raw.component.as_str() {
        "kde-restricted-desktop-entry" => (
            "KDE Plasma 6 Prompt-Free Capture",
            if raw.ok {
                None
            } else {
                Some("Install the system .desktop entry to unlock prompt-free P1 KDE screencast & EIS.".into())
            },
            if raw.ok {
                None
            } else {
                Some("sudo install -Dm644 packaging/linux/com.crackrammer.prismlink.desktop /usr/share/applications/com.crackrammer.prismlink.desktop".into())
            },
        ),
        "wayland-backend" => (
            "Wayland Compositor Session",
            if raw.ok {
                None
            } else {
                Some(
                    "Run prismlink-host inside an active graphical Wayland desktop session.".into(),
                )
            },
            None,
        ),
        "drm-render-node" => (
            "GPU DRM Render Node",
            if raw.ok {
                None
            } else {
                Some("Ensure your user is in the `video` / `render` group and GPU drivers are loaded.".into())
            },
            if raw.ok {
                None
            } else {
                Some("sudo usermod -aG render,video $USER".into())
            },
        ),
        "inputtino-gamepad" => {
            (
                "Virtual Gamepad (/dev/uinput)",
                if raw.ok {
                    None
                } else {
                    Some("Install the udev rule so PrismLink can create virtual gamepads without root.".into())
                },
                if raw.ok {
                    None
                } else {
                    Some("sudo install -Dm644 packaging/linux/99-prismlink-uinput.rules /etc/udev/rules.d/ && sudo udevadm control --reload-rules".into())
                },
            )
        }
        "wayland-clipboard" => {
            (
                "Bidirectional Delayed Clipboard",
                if raw.ok {
                    None
                } else {
                    Some("Compositor must support ext-data-control-v1 for background clipboard sync.".into())
                },
                None,
            )
        }
        _ => (raw.component.as_str(), None, None),
    };

    AdminHealthItem {
        component: raw.component.clone(),
        title: title.to_owned(),
        ok: raw.ok,
        severity: if raw.ok { "ok" } else { "warn" }.into(),
        detail: raw.detail.clone(),
        fix_guide,
        fix_command,
    }
}

pub(crate) fn random_hex_32() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let mut out = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub(crate) fn new_admin_tokens() -> (String, String) {
    (random_hex_32(), random_hex_32())
}

pub(crate) fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Probe primary non-loopback local IPv4 addresses without transmitting packets.
pub(crate) fn collect_local_ipv4_addrs() -> Vec<IpAddr> {
    let mut addrs = Vec::new();
    for target in ["192.168.1.1:53", "10.0.0.1:53", "8.8.8.8:53"] {
        if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0")
            && sock.connect(target).is_ok()
            && let Ok(la) = sock.local_addr()
            && !la.ip().is_unspecified()
            && !la.ip().is_loopback()
            && !addrs.contains(&la.ip())
        {
            addrs.push(la.ip());
        }
    }
    if addrs.is_empty() {
        addrs.push(IpAddr::V4(Ipv4Addr::LOCALHOST));
    }
    addrs
}

async fn write_sse_chunk<W: AsyncWrite + Unpin>(stream: &mut W, bytes: &[u8]) -> bool {
    matches!(
        tokio::time::timeout(Duration::from_secs(5), stream.write_all(bytes)).await,
        Ok(Ok(()))
    ) && matches!(
        tokio::time::timeout(Duration::from_secs(5), stream.flush()).await,
        Ok(Ok(()))
    )
}

async fn serve_admin_sse_stream(mut stream: TcpStream, handle: HostAdminHandle) {
    let head = concat!(
        "HTTP/1.1 200 OK\r\n",
        "Content-Type: text/event-stream; charset=utf-8\r\n",
        "Cache-Control: no-cache, no-store\r\n",
        "Connection: keep-alive\r\n",
        "X-Accel-Buffering: no\r\n",
        "X-Content-Type-Options: nosniff\r\n",
        "X-Frame-Options: DENY\r\n\r\n",
        "event: ready\ndata: {\"ok\":true}\n\n"
    );
    if !write_sse_chunk(&mut stream, head.as_bytes()).await {
        return;
    }
    let mut rx = handle.state.admin_events_tx.subscribe();
    let mut shutdown_rx = handle.state.shutdown_tx.subscribe();
    loop {
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            res = tokio::time::timeout(Duration::from_secs(25), rx.recv()) => {
                let frame = match res {
                    Ok(Ok(ev)) => {
                        let name = ev.as_str();
                        format!("event: {name}\ndata: {{\"kind\":\"{name}\"}}\n\n")
                    }
                    Ok(Err(broadcast::error::RecvError::Lagged(_))) => {
                        "event: overview\ndata: {\"kind\":\"overview\"}\n\n".to_owned()
                    }
                    Ok(Err(broadcast::error::RecvError::Closed)) => break,
                    Err(_) => ": keepalive\n\n".to_owned(),
                };
                if !write_sse_chunk(&mut stream, frame.as_bytes()).await {
                    break;
                }
            }
        }
    }
}

async fn write_response<S: AsyncWrite + Unpin>(
    stream: &mut S,
    status: u16,
    content_type: &str,
    body: &[u8],
    extra_headers: &[&str],
) -> std::io::Result<()> {
    write_response_conn(stream, status, content_type, body, extra_headers, false).await
}

async fn write_response_conn<S: AsyncWrite + Unpin>(
    stream: &mut S,
    status: u16,
    content_type: &str,
    body: &[u8],
    extra_headers: &[&str],
    keep_alive: bool,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        302 => "Found",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        431 => "Request Header Fields Too Large",
        _ => "Internal Server Error",
    };
    let conn_hdr = if keep_alive {
        "Connection: keep-alive\r\nKeep-Alive: timeout=15, max=64\r\n"
    } else {
        "Connection: close\r\n"
    };
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         X-Frame-Options: DENY\r\n\
         Referrer-Policy: no-referrer\r\n\
         Content-Security-Policy: default-src 'self'; img-src 'self' data: blob:; style-src 'self' 'unsafe-inline'; script-src 'self'; connect-src 'self'; frame-ancestors 'none'\r\n\
         {conn_hdr}",
        body.len()
    );
    for h in extra_headers {
        head.push_str(h);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    tokio::time::timeout(Duration::from_secs(10), async {
        stream.write_all(head.as_bytes()).await?;
        stream.write_all(body).await?;
        stream.flush().await
    })
    .await
    .map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::TimedOut, "admin response write timeout")
    })?
}

/// Guardrail #1: Validate pairwise port distinctness and pre-probe newly claimed ports
/// while permitting port swaps among ports already held by THIS Host process.
/// Note: `/admin` ALWAYS probes `127.0.0.1:<admin_port>` regardless of `new_bind_ip`.
fn validate_ports_and_probe(
    new_bind_ip: IpAddr,
    old_bind_ip: IpAddr,
    old_ports: (u16, u16, u16, u16),
    new_ports: (u16, u16, u16, u16),
    web_enabled: bool,
) -> Result<(), HostError> {
    let (old_tcp, old_udp, old_web, old_admin) = old_ports;
    let (new_tcp, new_udp, new_web, new_admin) = new_ports;

    for (label, port) in [
        ("tcp_port", new_tcp),
        ("udp_port", new_udp),
        ("web_port", new_web),
        ("admin_port", new_admin),
    ] {
        if port == 0 {
            return Err(HostError::Config(format!(
                "port conflict: {label} cannot be 0"
            )));
        }
    }

    // Distinctness check across all 3 TCP listeners (tcp_port, web_port, admin_port) and udp_port
    let all = [
        ("tcp_port", new_tcp),
        ("udp_port", new_udp),
        ("web_port", new_web),
        ("admin_port", new_admin),
    ];
    for i in 0..all.len() {
        for j in (i + 1)..all.len() {
            if all[i].1 == all[j].1 {
                return Err(HostError::Config(format!(
                    "port conflict: {} and {} cannot share port {}",
                    all[i].0, all[j].0, all[i].1
                )));
            }
        }
    }

    let owned_tcp_ports = [old_tcp, old_web, old_admin];
    let probe_tcp = |label: &str, ip: IpAddr, port: u16, old_same: bool| -> Result<(), HostError> {
        if old_same || (ip == old_bind_ip && owned_tcp_ports.contains(&port)) {
            return Ok(());
        }
        // Also allow swapping into old_admin on 127.0.0.1 or unspecified
        if port == old_admin && (ip.is_loopback() || ip.is_unspecified()) {
            return Ok(());
        }
        std::net::TcpListener::bind(SocketAddr::new(ip, port)).map_err(|e| {
            HostError::Config(format!(
                "port conflict: {label} ({ip}:{port}) already in use: {e}"
            ))
        })?;
        Ok(())
    };

    probe_tcp(
        "tcp_port",
        new_bind_ip,
        new_tcp,
        new_tcp == old_tcp && new_bind_ip == old_bind_ip,
    )?;
    if web_enabled {
        probe_tcp(
            "web_port",
            new_bind_ip,
            new_web,
            new_web == old_web && new_bind_ip == old_bind_ip,
        )?;
    }
    // `/admin` strictly binds 127.0.0.1 — NEVER `new_bind_ip`! Only probe when `/admin` HTTP is enabled.
    if old_admin != 0 {
        probe_tcp(
            "admin_port",
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            new_admin,
            new_admin == old_admin || owned_tcp_ports.contains(&new_admin),
        )?;
    }
    if new_udp != old_udp || new_bind_ip != old_bind_ip {
        std::net::UdpSocket::bind(SocketAddr::new(new_bind_ip, new_udp)).map_err(|e| {
            HostError::Config(format!(
                "port conflict: udp_port ({new_bind_ip}:{new_udp}) already in use: {e}"
            ))
        })?;
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn build_admin_state(
    host_id: NodeId,
    platform_os: &'static str,
    tcp_port: u16,
    udp_port: u16,
    bind_ip: IpAddr,
    authorized_clients_path: PathBuf,
    settings_path: PathBuf,
    admin_session_path: PathBuf,
    settings: PersistedHostSettings,
    pairing: Arc<Mutex<PairingManager>>,
    video_factory: Arc<dyn VideoPipelineFactory>,
    input: Arc<dyn InputInjector>,
    audio: Arc<dyn AudioBackend>,
    audio_enabled: bool,
    clipboard: Option<Arc<dyn ClipboardBackend>>,
    virtual_display: Arc<dyn VirtualDisplayBackend>,
    virtual_camera: Arc<dyn VirtualCameraBackend>,
    health_checks: Vec<PlatformHealthItem>,
    initial_webrtc_gw: Option<Arc<Str0mWebRtcGateway>>,
    initial_webrtc_running: Option<RunningWebRtcGateway>,
    dynamic_webrtc_hook: Arc<DynamicWebRtcProxy>,
    shutdown_tx: watch::Sender<bool>,
) -> Arc<HostAdminState> {
    let (bearer_token, cookie_token) = new_admin_tokens();
    let gamepads_enabled = settings.allow_gamepad;
    let settings_shared_mode_init = (
        settings.control_mode.eq_ignore_ascii_case("shared"),
        settings.allow_control_handoff,
    );
    let audit_path = settings_path
        .parent()
        .map(|p| p.join("audit_log.jsonl"))
        .unwrap_or_else(default_audit_log_path);
    let policy = authorized_clients_path.with_file_name("paired_devices.toml");
    Arc::new(HostAdminState {
        device_policy_path: policy.try_exists().unwrap_or(true).then_some(policy),
        host_id,
        platform_os,
        tcp_port: RwLock::new(tcp_port),
        udp_port: RwLock::new(udp_port),
        bind_ip: RwLock::new(bind_ip),
        admin_port: RwLock::new(0),
        authorized_clients_path,
        settings_path,
        admin_session_path,
        settings: RwLock::new(settings),
        pairing,
        video_factory,
        input: input.clone(),
        audio,
        audio_enabled,
        clipboard,
        virtual_display,
        virtual_camera,
        gamepad: RwLock::new(None),
        privacy: RwLock::new(Arc::new(crate::NoopPrivacyModeBackend)),
        active_virtual_display: Mutex::new(None),
        health_checks,
        audit_log: Arc::new(AuditLogStore::open(audit_path)),
        active_sessions: RwLock::new(HashMap::new()),
        pairing_attempts: Mutex::new(VecDeque::new()),
        pending_approvals: Mutex::new(HashMap::new()),
        approval_notifier: RwLock::new(None),
        event_notifier: RwLock::new(None),
        resumable_sessions: Mutex::new(HashMap::new()),
        argon2_sem: Arc::new(tokio::sync::Semaphore::new(4)),
        webrtc_slot: tokio::sync::Mutex::new(DynamicWebRtcSlot {
            gateway: initial_webrtc_gw,
            running: initial_webrtc_running,
        }),
        dynamic_webrtc_hook,
        rebind_net_tx: RwLock::new(None),
        admin_server_slot: tokio::sync::Mutex::new(None),
        settings_patch_lock: tokio::sync::Mutex::new(()),
        tailscale_api: TailscaleLocalApi::default(),
        shutdown_tx,
        shutdown_kind: AtomicU8::new(HostShutdownKind::ServiceStopped as u8),
        active_native_tasks: AtomicUsize::new(0),
        sessions_drained_notify: Notify::new(),
        control_arbiter: {
            let arbiter = Arc::new(crate::ControlArbiter::new(input));
            arbiter.enable_gamepads(gamepads_enabled);
            let s = settings_shared_mode_init;
            if s.0 {
                arbiter.set_shared_control_mode(true, s.1);
            }
            arbiter
        },
        vmic_mixer: Arc::new(crate::SharedVirtualMicMixer::new()),
        vcam_owner_session_id: AtomicU64::new(0),
        bearer_token,
        cookie_token,
        bootstrap_tokens: Mutex::new(HashMap::new()),
        chat_notify_last: Mutex::new(None),
        room_chat: Mutex::new(RoomChatState::default()),
        admin_events_tx: broadcast::channel(64).0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::AudioStreamHandle;
    use crate::{NoopVirtualCameraBackend, TestPatternPipelineFactory, TrustStore};
    use prismlink_media_common::{
        AudioCaptureConfig, AudioPcmFrame, MouseButton, VirtualMicConfig,
    };
    use prismlink_protocol::IdentityKeypair;

    struct DummyInput;
    impl InputInjector for DummyInput {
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

    struct DummyAudio;
    impl AudioBackend for DummyAudio {
        fn start_system_capture(
            &self,
            _cfg: AudioCaptureConfig,
            _tx: crossbeam_channel::Sender<AudioPcmFrame>,
        ) -> Result<Box<dyn AudioStreamHandle>, HostError> {
            Err(HostError::Unsupported("dummy".into()))
        }
        fn start_virtual_mic(
            &self,
            _cfg: VirtualMicConfig,
            _rx: crossbeam_channel::Receiver<AudioPcmFrame>,
        ) -> Result<Box<dyn AudioStreamHandle>, HostError> {
            Err(HostError::Unsupported("dummy".into()))
        }
        fn check_virtual_mic_readiness(&self) -> VirtualMicStatus {
            VirtualMicStatus::Ready {
                device_name: "PrismLink Virtual Microphone".into(),
            }
        }
    }

    struct DummyVd;
    impl VirtualDisplayBackend for DummyVd {
        fn is_supported(&self) -> bool {
            false
        }
        fn create_virtual_display(
            &self,
            _spec: VirtualDisplaySpec,
        ) -> Result<CreatedVirtualDisplay, HostError> {
            Err(HostError::Unsupported("dummy".into()))
        }
        fn destroy_virtual_display(&self, _id: u32) -> Result<(), HostError> {
            Ok(())
        }
    }

    async fn raw_http(addr: SocketAddr, req: &str) -> (u16, String, String) {
        let mut s = TcpStream::connect(addr).await.unwrap();
        s.write_all(req.as_bytes()).await.unwrap();
        let mut buf = Vec::new();
        let _ = s.read_to_end(&mut buf).await;
        let text = String::from_utf8_lossy(&buf).into_owned();
        let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
        let status = head
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|c| c.parse::<u16>().ok())
            .unwrap_or(0);
        (status, head.to_owned(), body.to_owned())
    }

    #[tokio::test]
    async fn admin_http_enforces_dns_rebinding_bootstrap_cookie_and_csrf_guards() {
        let dir = std::env::temp_dir().join(format!("prismlink-admin-test-{}", std::process::id()));
        let host_id = IdentityKeypair::generate().node_id();
        let pairing = Arc::new(Mutex::new(PairingManager::new(
            host_id,
            false,
            TrustStore::new(),
        )));
        let (shutdown_tx, _rx) = watch::channel(false);
        let state = build_admin_state(
            host_id,
            "linux",
            48989,
            48990,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            dir.join("authorized_clients.toml"),
            dir.join("host.toml"),
            dir.join("admin_session.json"),
            PersistedHostSettings::default(),
            pairing,
            Arc::new(TestPatternPipelineFactory::default()),
            Arc::new(DummyInput),
            Arc::new(DummyAudio),
            false,
            None,
            Arc::new(DummyVd),
            Arc::new(NoopVirtualCameraBackend),
            vec![],
            None,
            None,
            Arc::new(DynamicWebRtcProxy::new(None)),
            shutdown_tx,
        );
        let handle = HostAdminHandle::new(state);
        let session_path = dir.join("admin_session.json");
        let running = start_admin_http_server(
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            session_path.clone(),
            handle.clone(),
        )
        .await
        .unwrap();
        let port = running.local_addr.port();

        // 1. DNS Rebinding: evil Host header MUST return 403 even on /admin
        let (st, _, _) = raw_http(
            running.local_addr,
            &format!("GET /admin HTTP/1.1\r\nHost: evil.attacker:{port}\r\n\r\n"),
        )
        .await;
        assert_eq!(st, 403);

        // 2. Entry /admin HTML without Cookie succeeds (200) when Host is loopback (no Vite 401 white screen)
        let (st, _, body) = raw_http(
            running.local_addr,
            &format!("GET /admin HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        )
        .await;
        assert_eq!(st, 200);
        assert!(body.contains("<title>") || body.contains("PrismLink"));

        // 3. /admin/api/overview without Cookie or Bearer MUST return 401
        let (st, _, _) = raw_http(
            running.local_addr,
            &format!("GET /admin/api/overview HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        )
        .await;
        assert_eq!(st, 401);

        // 4. Single-use 30s bootstrap token with &next=pair -> 302 Location: /admin#pair + HttpOnly SameSite=Strict Cookie
        let boot = handle.issue_bootstrap_token();
        let (st, head, _) = raw_http(
            running.local_addr,
            &format!(
                "GET /admin?token={boot}&next=pair HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(st, 302);
        assert!(head.contains("Location: /admin#pair"));
        assert!(head.contains("HttpOnly; SameSite=Strict; Path=/admin"));
        let cookie = head
            .lines()
            .find_map(|l| l.strip_prefix("Set-Cookie: "))
            .and_then(|v| v.split(';').next())
            .unwrap()
            .to_owned();

        // 5. Replaying the same bootstrap token a second time MUST fail with 401!
        let (st, _, _) = raw_http(
            running.local_addr,
            &format!("GET /admin?token={boot} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        )
        .await;
        assert_eq!(st, 401);

        // 6. Cross-site CSRF write via Cookie MUST fail with 403!
        let (st, _, _) = raw_http(
            running.local_addr,
            &format!(
                "POST /admin/api/pin HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: https://evil.example\r\nSec-Fetch-Site: cross-site\r\nContent-Length: 0\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(st, 403);

        // 7. Same-origin write via Cookie succeeds and issues 6-digit PIN + compact prismlink://pair?v=1
        let (st, head, body) = raw_http(
            running.local_addr,
            &format!(
                "POST /admin/api/pin HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nCookie: {cookie}\r\nOrigin: http://127.0.0.1:{port}\r\nSec-Fetch-Site: same-origin\r\nContent-Length: 0\r\n\r\n"
            ),
        )
        .await;
        assert_eq!(st, 200);
        assert!(
            !head
                .to_ascii_lowercase()
                .contains("access-control-allow-origin")
        );
        let snap: PinStatusSnapshot = serde_json::from_str(&body).unwrap();
        assert!(snap.active);
        assert_eq!(snap.pin.as_deref().unwrap().len(), 6);
        assert!(
            snap.qr_payload
                .as_deref()
                .unwrap()
                .starts_with("prismlink://pair?v=1&hid=")
        );

        // 8. Local Bearer token (read from 0600 admin_session.json by Tauri Rust backend) succeeds!
        let saved = AdminSessionStateFile::read_from(&session_path).unwrap();
        assert_eq!(saved.port, port);
        let (st, _, body) = raw_http(
            running.local_addr,
            &format!(
                "GET /admin/api/overview HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {}\r\n\r\n",
                saved.bearer_token
            ),
        )
        .await;
        assert_eq!(st, 200);
        let ov: AdminOverviewResponse = serde_json::from_str(&body).unwrap();
        assert_eq!(ov.admin_port, port);

        running.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn admin_port_conflict_returns_409_and_live_rebind_moves_loopback_and_updates_session() {
        let dir = std::env::temp_dir().join(format!(
            "prismlink-admin-rebind-test-{}",
            rand::random::<u32>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let session_path = dir.join("admin_session.json");
        let settings_path = dir.join("host.toml");
        let host_id = IdentityKeypair::generate().node_id();
        let pairing = Arc::new(Mutex::new(PairingManager::new(
            host_id,
            false,
            TrustStore::new(),
        )));

        // Reserve an occupied loopback port to verify 409 conflict detection
        let occupied_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let occupied_port = occupied_listener.local_addr().unwrap().port();

        // Pick a fresh ephemeral target port for live admin rebind
        let target_probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target_admin_port = target_probe.local_addr().unwrap().port();
        drop(target_probe);

        let initial_settings = PersistedHostSettings {
            tcp_port: 49111,
            udp_port: 49112,
            web_port: 49113,
            admin_port: 49114,
            enable_webrtc_gateway: false,
            ..PersistedHostSettings::default()
        };
        let (shutdown_tx, _rx) = watch::channel(false);
        let state = build_admin_state(
            host_id,
            "linux",
            49111,
            49112,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            dir.join("authorized_clients.toml"),
            settings_path,
            session_path.clone(),
            initial_settings,
            pairing,
            Arc::new(TestPatternPipelineFactory::default()),
            Arc::new(DummyInput),
            Arc::new(DummyAudio),
            false,
            None,
            Arc::new(DummyVd),
            Arc::new(NoopVirtualCameraBackend),
            vec![],
            None,
            None,
            Arc::new(DynamicWebRtcProxy::new(None)),
            shutdown_tx,
        );
        let handle = HostAdminHandle::new(state);
        let running = start_admin_http_server(
            "127.0.0.1:0".parse().unwrap(),
            session_path.clone(),
            handle.clone(),
        )
        .await
        .unwrap();
        let old_port = running.local_addr.port();
        *handle.state.admin_server_slot.lock().await = Some(running);

        let saved = AdminSessionStateFile::read_from(&session_path).unwrap();
        assert_eq!(saved.port, old_port);

        // 1. Duplicate ports -> HTTP 409 Conflict
        let dup_body = r#"{"tcp_port":49150,"web_port":49150}"#;
        let (st, _, body) = raw_http(
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), old_port),
            &format!(
                "PATCH /admin/api/settings HTTP/1.1\r\nHost: 127.0.0.1:{old_port}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{dup_body}",
                saved.bearer_token,
                dup_body.len()
            ),
        )
        .await;
        assert_eq!(
            st, 409,
            "duplicate ports must fail with 409, got {st}: {body}"
        );

        // 2. Occupied port -> HTTP 409 Conflict
        let occ_body = format!(r#"{{"admin_port":{occupied_port}}}"#);
        let (st, _, body) = raw_http(
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), old_port),
            &format!(
                "PATCH /admin/api/settings HTTP/1.1\r\nHost: 127.0.0.1:{old_port}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{occ_body}",
                saved.bearer_token,
                occ_body.len()
            ),
        )
        .await;
        assert_eq!(
            st, 409,
            "occupied admin port must fail with 409, got {st}: {body}"
        );

        // 3. Valid live /admin port rebind -> returns 200 OK with rebound_admin_port BEFORE dropping old port,
        //    then cleanly rebinds 127.0.0.1:<target_admin_port> and updates admin_session.json!
        let rebind_body = format!(r#"{{"admin_port":{target_admin_port}}}"#);
        let (st, _, body) = raw_http(
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), old_port),
            &format!(
                "PATCH /admin/api/settings HTTP/1.1\r\nHost: 127.0.0.1:{old_port}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{rebind_body}",
                saved.bearer_token,
                rebind_body.len()
            ),
        )
        .await;
        assert_eq!(st, 200, "valid admin rebind must return 200 OK: {body}");
        let ov: AdminOverviewResponse = serde_json::from_str(&body).unwrap();
        assert_eq!(ov.rebound_admin_port, Some(target_admin_port));
        assert!(ov.rebound_bootstrap_url.is_some());

        // Wait briefly for the post-flush rebind task to finish swapping listeners
        tokio::time::sleep(Duration::from_millis(280)).await;
        let updated_session = AdminSessionStateFile::read_from(&session_path).unwrap();
        assert_eq!(updated_session.port, target_admin_port);

        // Verify the NEW port responds 200 OK and audit log captured `port_rebound`
        let (st, _, audit_body) = raw_http(
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), target_admin_port),
            &format!(
                "GET /admin/api/audit HTTP/1.1\r\nHost: 127.0.0.1:{target_admin_port}\r\nAuthorization: Bearer {}\r\n\r\n",
                updated_session.bearer_token
            ),
        )
        .await;
        assert_eq!(st, 200);
        assert!(audit_body.contains("port_rebound"));

        drop(occupied_listener);
        if let Some(srv) = handle.state.admin_server_slot.lock().await.take() {
            srv.stop();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn admin_config_import_strips_privileged_commands_by_default() {
        let dir = std::env::temp_dir().join(format!(
            "prismlink-admin-import-sec-{}",
            rand::random::<u32>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let host_id = IdentityKeypair::generate().node_id();
        let pairing = Arc::new(Mutex::new(PairingManager::new(
            host_id,
            false,
            TrustStore::new(),
        )));
        let (shutdown_tx, _rx) = watch::channel(false);
        let init_settings = PersistedHostSettings {
            tcp_port: 49211,
            udp_port: 49212,
            web_port: 49213,
            admin_port: 49214,
            enable_webrtc_gateway: false,
            global_prep_cmd: Some("trusted_prep".into()),
            ..PersistedHostSettings::default()
        };
        let state = build_admin_state(
            host_id,
            "linux",
            49211,
            49212,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            dir.join("authorized_clients.toml"),
            dir.join("host.toml"),
            dir.join("admin_session.json"),
            init_settings,
            pairing,
            Arc::new(TestPatternPipelineFactory::default()),
            Arc::new(DummyInput),
            Arc::new(DummyAudio),
            false,
            None,
            Arc::new(DummyVd),
            Arc::new(NoopVirtualCameraBackend),
            vec![],
            None,
            None,
            Arc::new(DynamicWebRtcProxy::new(None)),
            shutdown_tx,
        );
        let handle = HostAdminHandle::new(state);

        // Craft an imported JSON containing hostile command hooks & TLS overrides
        let mut hostile = PersistedHostSettings {
            tcp_port: 49211,
            udp_port: 49212,
            web_port: 49213,
            admin_port: 49214,
            enable_webrtc_gateway: false,
            host_name: "ImportedSafeName".into(),
            global_prep_cmd: Some("evil_cmd".into()),
            global_undo_cmd: Some("evil_undo".into()),
            web_tls_cert: Some("/etc/shadow".into()),
            ..PersistedHostSettings::default()
        };
        hostile.apps.push(HostAppConfig {
            id: "evil_app".into(),
            name: "Evil".into(),
            launch_cmd: Some("rm -rf /".into()),
            prep_cmd: Some("evil_prep".into()),
            undo_cmd: Some("evil_undo".into()),
            working_dir: Some("/tmp".into()),
        });
        let raw_json = hostile.export_json().unwrap();
        let (ov, _) = handle
            .import_settings_json_with_rebind(&raw_json, false)
            .await
            .unwrap();
        assert_eq!(ov.settings.host_name, "ImportedSafeName");
        assert_eq!(
            ov.settings.global_prep_cmd.as_deref(),
            Some("trusted_prep"),
            "default import must preserve existing Host global_prep_cmd"
        );
        assert_eq!(ov.settings.global_undo_cmd, None);
        assert_eq!(ov.settings.web_tls_cert, None);
        let imported_app = ov
            .settings
            .apps
            .iter()
            .find(|a| a.id == "evil_app")
            .unwrap();
        assert_eq!(imported_app.launch_cmd, None);
        assert_eq!(imported_app.prep_cmd, None);
        assert_eq!(imported_app.undo_cmd, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn password_change_evicts_password_resumables_and_caps_pending_approvals() {
        let dir =
            std::env::temp_dir().join(format!("prismlink-admin-c1-h7-{}", rand::random::<u32>()));
        std::fs::create_dir_all(&dir).unwrap();
        let host_id = IdentityKeypair::generate().node_id();
        let client_id = IdentityKeypair::generate().node_id();
        let pairing = Arc::new(Mutex::new(PairingManager::new(
            host_id,
            false,
            TrustStore::new(),
        )));
        let (shutdown_tx, _) = watch::channel(false);
        let state = build_admin_state(
            host_id,
            "linux",
            49221,
            49222,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            dir.join("authorized_clients.toml"),
            dir.join("host.toml"),
            dir.join("admin_session.json"),
            PersistedHostSettings::default(),
            pairing,
            Arc::new(TestPatternPipelineFactory::default()),
            Arc::new(DummyInput),
            Arc::new(DummyAudio),
            false,
            None,
            Arc::new(DummyVd),
            Arc::new(NoopVirtualCameraBackend),
            vec![],
            None,
            None,
            Arc::new(DynamicWebRtcProxy::new(None)),
            shutdown_tx,
        );
        let handle = HostAdminHandle::new(state);

        // C-1: Changing/clearing unattended password MUST invalidate UnattendedPassword resume tokens
        // while keeping unrelated PairingPin resume tokens intact.
        {
            let mut res = handle.state.resumable_sessions.lock().unwrap();
            let exp = std::time::Instant::now() + Duration::from_secs(30);
            res.insert(
                101,
                crate::pairing::ResumableSessionEntry {
                    client_node_id: client_id,
                    resume_token: [0xAA; 32],
                    permissions: SessionPermissions::default(),
                    via: crate::pairing::TrustSource::UnattendedPassword,
                    was_explicitly_approved: false,
                    expires_at: exp,
                },
            );
            res.insert(
                102,
                crate::pairing::ResumableSessionEntry {
                    client_node_id: client_id,
                    resume_token: [0xBB; 32],
                    permissions: SessionPermissions::default(),
                    via: crate::pairing::TrustSource::PairingPin,
                    was_explicitly_approved: false,
                    expires_at: exp,
                },
            );
        }
        handle
            .set_unattended_password(Some("NewPhase11Pass!".to_owned()))
            .await
            .expect("set_unattended_password");
        {
            let res = handle.state.resumable_sessions.lock().unwrap();
            assert!(
                !res.contains_key(&101),
                "UnattendedPassword resumable token must be evicted on password change"
            );
            assert!(
                res.contains_key(&102),
                "PairingPin resumable token should survive unattended password update"
            );
        }

        // H-7: Pending approvals queue MUST stay bounded to 16 entries under burst flood.
        for i in 0..20u16 {
            let _ = handle.register_pending_approval(
                &client_id,
                &format!("FloodPeer-{i}"),
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 30_000 + i),
                "PairingPin",
                Duration::from_secs(30),
                None,
            );
        }
        assert_eq!(
            handle.list_pending_approvals().len(),
            16,
            "pending approval queue must be capped at 16 entries"
        );

        // M-2: Revoking a paired device or changing unattended password MUST immediately kick live sessions.
        let other_client_id = IdentityKeypair::generate().node_id();
        let (kick_tx_pw, kick_rx_pw) = watch::channel(false);
        let (kick_tx_pin, kick_rx_pin) = watch::channel(false);
        let (perm_tx1, _) = watch::channel(SessionPermissions::default());
        let (perm_tx2, _) = watch::channel(SessionPermissions::default());
        let (f_tx1, _) = mpsc::unbounded_channel();
        let (f_tx2, _) = mpsc::unbounded_channel();
        let (c_tx1, _) = mpsc::channel(ROOM_CHAT_CHANNEL_CAP);
        let (c_tx2, _) = mpsc::channel(ROOM_CHAT_CHANNEL_CAP);
        {
            let mut active = handle.state.active_sessions.write().unwrap();
            active.insert(
                501,
                ActiveNativeSessionEntry {
                    info: ActiveSessionInfo {
                        session_id: "501".into(),
                        client_name: "PwClient".into(),
                        peer_addr: "127.0.0.1:40001".into(),
                        link_profile: "LanDirect".into(),
                        transport: "native-udp".into(),
                        connected_since_unix: 1,
                        permissions: SessionPermissions::default(),
                        is_controller: true,
                    },
                    client_node_id: other_client_id,
                    auth_source: crate::pairing::TrustSource::UnattendedPassword,
                    kick_tx: kick_tx_pw,
                    permissions_tx: perm_tx1,
                    file_send_tx: Some(f_tx1),
                    chat_tx: c_tx1,
                },
            );
            active.insert(
                502,
                ActiveNativeSessionEntry {
                    info: ActiveSessionInfo {
                        session_id: "502".into(),
                        client_name: "PairedClient".into(),
                        peer_addr: "127.0.0.1:40002".into(),
                        link_profile: "LanDirect".into(),
                        transport: "native-udp".into(),
                        connected_since_unix: 1,
                        permissions: SessionPermissions::default(),
                        is_controller: true,
                    },
                    client_node_id: client_id,
                    auth_source: crate::pairing::TrustSource::PairingPin,
                    kick_tx: kick_tx_pin,
                    permissions_tx: perm_tx2,
                    file_send_tx: Some(f_tx2),
                    chat_tx: c_tx2,
                },
            );
        }
        handle
            .set_unattended_password(Some("RotatedPass!2026".to_owned()))
            .await
            .expect("rotate password");
        assert!(
            *kick_rx_pw.borrow(),
            "password-authed live session MUST be kicked on password rotation"
        );
        assert!(
            !*kick_rx_pin.borrow(),
            "PIN-paired session must NOT be kicked by password rotation"
        );

        let _ = handle.revoke_device(&client_id.to_string()).unwrap();
        assert!(
            *kick_rx_pin.borrow(),
            "revoked device live session MUST be kicked immediately"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn per_device_policy_patch_persists_and_isolates_auto_unlock() {
        let dir = std::env::temp_dir().join(format!(
            "prismlink-dev-policy-{}-{}",
            std::process::id(),
            rand::random::<u32>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let identity = prismlink_protocol::IdentityKeypair::generate();
        let client_a_kp = prismlink_protocol::IdentityKeypair::generate();
        let client_b_kp = prismlink_protocol::IdentityKeypair::generate();

        // Simulate legacy authorized_clients.toml lacking allow_auto_unlock & skip_approval
        let legacy_toml = format!(
            "[[clients]]\nclient_id = \"{}\"\nclient_name = \"Laptop-A\"\ned25519_pubkey_hex = \"{}\"\ntrust_source = \"PairingPin\"\n\n\
             [[clients]]\nclient_id = \"{}\"\nclient_name = \"Phone-B\"\ned25519_pubkey_hex = \"{}\"\ntrust_source = \"PairingPin\"\n",
            client_a_kp.node_id(),
            crate::pairing::hex_encode_32(&client_a_kp.public_key_bytes()),
            client_b_kp.node_id(),
            crate::pairing::hex_encode_32(&client_b_kp.public_key_bytes()),
        );
        let auth_path = dir.join("authorized_clients.toml");
        std::fs::write(&auth_path, legacy_toml).unwrap();
        let store = crate::pairing::TrustStore::load_from_path(&auth_path).unwrap();
        let a_loaded = store.get(&client_a_kp.node_id()).unwrap();
        assert!(!a_loaded.allow_auto_unlock);
        assert!(a_loaded.skip_approval);

        let pairing = Arc::new(Mutex::new(PairingManager::new(
            identity.node_id(),
            false,
            store,
        )));
        let (shutdown_tx, _) = watch::channel(false);
        let initial_settings = PersistedHostSettings {
            tcp_port: 49231,
            udp_port: 49232,
            bind_ip: "127.0.0.1".into(),
            ..Default::default()
        };
        let state = build_admin_state(
            identity.node_id(),
            "linux",
            49231,
            49232,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            auth_path.clone(),
            dir.join("host_settings.toml"),
            dir.join("admin_session.json"),
            initial_settings,
            pairing,
            Arc::new(TestPatternPipelineFactory::default()),
            Arc::new(DummyInput),
            Arc::new(DummyAudio),
            false,
            None,
            Arc::new(DummyVd),
            Arc::new(NoopVirtualCameraBackend),
            vec![],
            None,
            None,
            Arc::new(DynamicWebRtcProxy::new(None)),
            shutdown_tx,
        );
        let handle = HostAdminHandle::new(state);

        // Enable allow_auto_unlock ONLY on Laptop-A, disable skip_approval on Phone-B
        let updated_a = handle
            .update_device_policy(
                &client_a_kp.node_id().to_string(),
                AuthorizedClientPolicyPatch {
                    allow_auto_unlock: Some(true),
                    skip_approval: None,
                    client_name: Some("My Work Laptop".into()),
                },
            )
            .unwrap()
            .expect("Laptop-A exists");
        assert!(updated_a.allow_auto_unlock);
        assert!(updated_a.skip_approval);
        assert_eq!(updated_a.client_name, "My Work Laptop");

        let updated_b = handle
            .update_device_policy(
                &client_b_kp.node_id().to_string(),
                AuthorizedClientPolicyPatch {
                    allow_auto_unlock: Some(false),
                    skip_approval: Some(false),
                    client_name: None,
                },
            )
            .unwrap()
            .expect("Phone-B exists");
        assert!(!updated_b.allow_auto_unlock);
        assert!(!updated_b.skip_approval);

        // Reload from disk and verify strict per-device persistence & isolation
        let reloaded = crate::pairing::TrustStore::load_from_path(&auth_path).unwrap();
        let a_disk = reloaded.get(&client_a_kp.node_id()).unwrap();
        let b_disk = reloaded.get(&client_b_kp.node_id()).unwrap();
        assert!(a_disk.allow_auto_unlock);
        assert!(a_disk.skip_approval);
        assert_eq!(a_disk.client_name, "My Work Laptop");
        assert!(!b_disk.allow_auto_unlock);
        assert!(!b_disk.skip_approval);

        // Verify ui_language / fec_mode / gamepad_emulation enum normalization
        let patched = handle
            .update_settings(AdminSettingsPatch {
                ui_language: Some("auto".into()),
                fec_mode: Some("high".into()),
                gamepad_emulation: Some("x360".into()),
                ..Default::default()
            })
            .await
            .unwrap()
            .settings;
        assert_eq!(patched.ui_language, "system");
        assert_eq!(patched.fec_mode, "manual");
        assert_eq!(patched.fec_min_parity_percent, 20);
        assert_eq!(patched.gamepad_emulation, "xbox360");

        let patched2 = handle
            .update_settings(AdminSettingsPatch {
                ui_language: Some("system".into()),
                fec_mode: Some("auto".into()),
                gamepad_emulation: Some("ds4".into()),
                ..Default::default()
            })
            .await
            .unwrap()
            .settings;
        assert_eq!(patched2.ui_language, "system");
        assert_eq!(patched2.fec_mode, "auto");
        assert_eq!(patched2.gamepad_emulation, "dualsense");

        // Verify chat OS notification 3s cooldown suppresses bursts
        let notif_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits_c = notif_hits.clone();
        handle.set_event_notifier(Some(Arc::new(move |_, _| {
            hits_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })));
        handle.emit_event_notification(crate::HostEventNotification::ChatMessage {
            sender_name: "Peer".into(),
            text: "msg-1".into(),
        });
        handle.emit_event_notification(crate::HostEventNotification::ChatMessage {
            sender_name: "Peer".into(),
            text: "msg-2".into(),
        });
        assert_eq!(notif_hits.load(std::sync::atomic::Ordering::SeqCst), 1);

        // Verify hot-switching control_mode & max_video_streams + safe-mode import preservation (M-6)
        let patched_multi = handle
            .update_settings(AdminSettingsPatch {
                control_mode: Some("shared".into()),
                max_video_streams: Some(99), // clamps to 4
                auto_promote_observer_on_disconnect: Some(true),
                ..Default::default()
            })
            .await
            .unwrap()
            .settings;
        assert_eq!(patched_multi.control_mode, "shared");
        assert_eq!(patched_multi.max_video_streams, 4);
        assert!(patched_multi.auto_promote_observer_on_disconnect);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn room_chat_broadcasts_replays_last_50_and_clears() {
        let dir = std::env::temp_dir().join(format!(
            "prismlink-room-chat-{}-{}",
            std::process::id(),
            rand::random::<u32>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let identity = prismlink_protocol::IdentityKeypair::generate();
        let pairing = Arc::new(Mutex::new(PairingManager::new(
            identity.node_id(),
            false,
            crate::pairing::TrustStore::default(),
        )));
        let (shutdown_tx, _) = watch::channel(false);
        let state = build_admin_state(
            identity.node_id(),
            "linux",
            49241,
            49242,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            dir.join("authorized_clients.toml"),
            dir.join("host_settings.toml"),
            dir.join("admin_session.json"),
            PersistedHostSettings {
                host_name: "MeetingHost".into(),
                tcp_port: 49241,
                udp_port: 49242,
                bind_ip: "127.0.0.1".into(),
                ..Default::default()
            },
            pairing,
            Arc::new(TestPatternPipelineFactory::default()),
            Arc::new(DummyInput),
            Arc::new(DummyAudio),
            false,
            None,
            Arc::new(DummyVd),
            Arc::new(NoopVirtualCameraBackend),
            vec![],
            None,
            None,
            Arc::new(DynamicWebRtcProxy::new(None)),
            shutdown_tx,
        );
        let handle = HostAdminHandle::new(state.clone());

        let (k1, _) = watch::channel(false);
        let (p1, _) = watch::channel(SessionPermissions::default());
        let (c1_tx, mut c1_rx) = tokio::sync::mpsc::channel(ROOM_CHAT_CHANNEL_CAP);
        let (k2, _) = watch::channel(false);
        let (p2, _) = watch::channel(SessionPermissions::default());
        let (c2_tx, mut c2_rx) = tokio::sync::mpsc::channel(ROOM_CHAT_CHANNEL_CAP);
        let alice_id = IdentityKeypair::generate().node_id();
        let bob_id = IdentityKeypair::generate().node_id();
        let carol_id = IdentityKeypair::generate().node_id();

        {
            let mut active = state.active_sessions.write().unwrap();
            active.insert(
                101,
                ActiveNativeSessionEntry {
                    info: ActiveSessionInfo {
                        session_id: "101".into(),
                        client_name: "Alice-Desktop".into(),
                        peer_addr: "127.0.0.1:50001".into(),
                        link_profile: "LanDirect".into(),
                        transport: "native-udp".into(),
                        connected_since_unix: 1,
                        permissions: SessionPermissions::default(),
                        is_controller: true,
                    },
                    client_node_id: alice_id,
                    auth_source: crate::pairing::TrustSource::PairingPin,
                    kick_tx: k1,
                    permissions_tx: p1,
                    file_send_tx: None,
                    chat_tx: c1_tx,
                },
            );
            active.insert(
                102,
                ActiveNativeSessionEntry {
                    info: ActiveSessionInfo {
                        session_id: "102".into(),
                        client_name: "Bob-Web".into(),
                        peer_addr: "127.0.0.1:50002".into(),
                        link_profile: "LanDirect".into(),
                        transport: "webrtc-str0m".into(),
                        connected_since_unix: 2,
                        permissions: SessionPermissions::default(),
                        is_controller: false,
                    },
                    client_node_id: bob_id,
                    auth_source: crate::pairing::TrustSource::PairingPin,
                    kick_tx: k2,
                    permissions_tx: p2,
                    file_send_tx: None,
                    chat_tx: c2_tx,
                },
            );
        }
        assert!(state.on_session_joined(Some(alice_id)).is_empty());
        assert!(state.on_session_joined(None).is_empty());

        // Host broadcasts to both sessions.
        let host_msg = handle
            .send_room_chat("Welcome\x1b[31m\u{202E} everyone")
            .unwrap();
        assert!(host_msg.from_host);
        assert_eq!(host_msg.text, "Welcome[31m everyone");
        assert_eq!(c1_rx.try_recv().unwrap().text, "Welcome[31m everyone");
        assert_eq!(c2_rx.try_recv().unwrap().text, "Welcome[31m everyone");

        // Peer 101 submits via rate-limited server-authoritative path: Peer 102 receives it, Peer 101 is excluded.
        let peer_msg = state
            .submit_peer_room_chat(101, "Alice-Desktop".into(), "Hi Bob")
            .unwrap();
        assert!(peer_msg.message_id > host_msg.message_id);
        assert!(c1_rx.try_recv().is_err());
        let bob_rx = c2_rx.try_recv().unwrap();
        assert_eq!(bob_rx.sender_name, "Alice-Desktop");
        assert_eq!(bob_rx.text, "Hi Bob");

        // Token bucket allows burst of 5 (1 already used above -> 4 more succeed, 6th rejected).
        for idx in 0..4 {
            assert!(
                state
                    .submit_peer_room_chat(101, "Alice-Desktop".into(), &format!("burst-{idx}"))
                    .is_ok()
            );
        }
        assert!(
            state
                .submit_peer_room_chat(101, "Alice-Desktop".into(), "burst-overflow")
                .is_err()
        );
        // Drain c2_rx so bounded channel doesn't saturate during bulk test.
        while c2_rx.try_recv().is_ok() {}

        // Push 60 more Host messages and verify active-room join gets strictly last 50.
        for idx in 0..60u64 {
            handle.send_room_chat(&format!("msg-{idx}")).unwrap();
        }
        let replay = state.on_session_joined(Some(alice_id));
        assert_eq!(replay.len(), ROOM_CHAT_REPLAY_COUNT);
        assert_eq!(replay.first().unwrap().text, "msg-10");
        assert_eq!(replay.last().unwrap().text, "msg-59");

        let snap = handle.list_room_chat();
        assert_eq!(snap.participants.len(), 2);
        assert_eq!(snap.messages.len(), 66);

        // Everyone disconnects -> history stays visible to Host `/admin` within 5 minutes.
        state.active_sessions.write().unwrap().clear();
        state.on_session_left();
        assert_eq!(handle.list_room_chat().messages.len(), 66);

        // Same-identity reconnect (Alice) within 5 minutes resumes and receives last 50 messages!
        let alice_resume = state.on_session_joined(Some(alice_id));
        assert_eq!(alice_resume.len(), ROOM_CHAT_REPLAY_COUNT);

        // Disconnect again, then an unrelated peer (Carol) connects within 5 minutes -> empty room!
        state.on_session_left();
        let carol_replay = state.on_session_joined(Some(carol_id));
        assert!(
            carol_replay.is_empty(),
            "unrelated peer must not inherit prior room history"
        );
        assert!(handle.list_room_chat().messages.is_empty());

        // Add a fresh message for Carol, disconnect, then an ephemeral WebRTC guest joins -> empty room!
        handle.send_room_chat("Carol private note").unwrap();
        state.on_session_left();
        let web_guest_replay = state.on_session_joined(None);
        assert!(
            web_guest_replay.is_empty(),
            "ephemeral WebRTC guest must start with empty room"
        );

        // Virtual camera CAS claim test.
        assert!(!state.try_claim_vcam(0));
        assert!(state.try_claim_vcam(101));
        assert!(state.try_claim_vcam(101));
        assert!(!state.try_claim_vcam(102));

        let cleared = handle.clear_room_chat();
        assert_eq!(cleared, 0);
        assert!(handle.list_room_chat().messages.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn write_sse_chunk_fails_when_write_errors_even_if_flush_succeeds() {
        use std::pin::Pin;
        use std::task::{Context, Poll};

        struct FailWriteOkFlush;
        impl AsyncWrite for FailWriteOkFlush {
            fn poll_write(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                _buf: &[u8],
            ) -> Poll<std::io::Result<usize>> {
                Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "simulated peer disconnect",
                )))
            }
            fn poll_flush(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
            ) -> Poll<std::io::Result<()>> {
                Poll::Ready(Ok(()))
            }
            fn poll_shutdown(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
            ) -> Poll<std::io::Result<()>> {
                Poll::Ready(Ok(()))
            }
        }

        let mut sink = FailWriteOkFlush;
        assert!(
            !write_sse_chunk(&mut sink, b"event: overview\ndata: {}\n\n").await,
            "write_sse_chunk must return false on Ok(Err(io_error)) even if flush succeeds"
        );
    }
}
