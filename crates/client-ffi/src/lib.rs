use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use prismlink_client_core::{
    ActiveClientSession, ClientAnnotationAction, ClientAnnotationEvent, ClientClipboardEvent,
    ClientControlHandoffEvent, ClientControlRole, ClientFileBrowserOp, ClientFileTransferEvent,
    ConnectOptions, ConnectOutcome, ConnectProgressEvent, connect_to_host_with_progress,
    wake_host_wol,
};
use prismlink_media_common::{
    AudioChannelLayout, ClipboardFormatMeta, GamepadKind, ScenePreset, VideoCodec, sha256_bytes,
};
use prismlink_net::{
    CandidateEndpoint, DiscoveryAggregator, EndpointSource, MdnsDiscoveryProvider,
};
use prismlink_protocol::{
    DiscreteEventKind, IdentityKeypair, LinkProfileKind, NodeId, parse_compact_or_full_node_id,
    proto,
};

mod adb_host_ffi;
mod android_host_server_ffi;
mod peer_daemon_ffi;
pub use adb_host_ffi::*;
pub use android_host_server_ffi::*;
pub use peer_daemon_ffi::*;

uniffi::setup_scaffolding!();

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidVideoFrame {
    pub frame_id: u32,
    pub timestamp_us: u64,
    pub is_idr: bool,
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidAudioFrame {
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub pcm_f32_le: Vec<u8>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidTelemetrySnapshot {
    pub link_label: String,
    pub rtt_ms: f32,
    pub fps: f32,
    pub bitrate_mbps: f32,
    pub packet_loss_pct: f32,
    pub fec_recovered: u64,
    pub max_udp_payload_bytes: u16,
    pub aec_backend: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidDisplayInfo {
    pub display_id: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_mhz: u32,
    pub primary: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidSessionPermissions {
    pub allow_keyboard_mouse: bool,
    pub allow_gamepad: bool,
    pub allow_clipboard: bool,
    pub allow_file_transfer: bool,
    pub allow_remote_power: bool,
    pub view_only: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidDisconnectReason {
    pub code: String,
    pub detail: String,
    pub allow_reconnect: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidControlState {
    pub controller_session_id: u64,
    pub controller_name: String,
    pub is_controller: bool,
    pub connected_clients: u32,
    pub observer_count: u32,
    pub handoff_available: bool,
    pub pending_handoff_request_id: u64,
    pub pending_requester_name: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidControlHandoffEvent {
    /// `"incoming_request"` or `"result"`.
    pub kind: String,
    pub request_id: u64,
    pub requester_name: String,
    pub approved: bool,
    pub new_controller_name: String,
    pub reason: String,
    pub timeout_secs: u32,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidAppUpdateResult {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub status: String,
    pub message: String,
    pub release_name: String,
    pub release_notes: String,
    pub release_url: String,
    pub asset_name: String,
    pub asset_url: String,
    pub asset_size: u64,
    pub asset_sha256: String,
    pub checked_at: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidPrivacyStatus {
    pub black_screen: bool,
    pub lock_physical_input: bool,
    pub supported: bool,
    pub detail: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidPendingApproval {
    pub host_name: String,
    pub detail: String,
    pub timeout_secs: u32,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidFileEntry {
    pub name: String,
    pub rel_path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub modified_unix_secs: u64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidFileBrowserResponse {
    pub request_id: u64,
    pub op: String,
    pub ok: bool,
    pub current_path: String,
    pub root_label: String,
    pub error: String,
    pub entries: Vec<AndroidFileEntry>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidFileTransferEvent {
    pub transfer_id: u64,
    pub direction: String,
    pub filename: String,
    pub bytes_transferred: u64,
    pub total_bytes: u64,
    pub status: String,
    pub detail: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidChatMessage {
    pub message_id: u64,
    pub sender_name: String,
    pub from_host: bool,
    pub text: String,
    pub timestamp_unix: u64,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidAnnotationPoint {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidAnnotationEvent {
    pub stroke_id: u64,
    pub action: String,
    pub display_id: u32,
    pub color_argb: u32,
    pub stroke_width: f32,
    pub points: Vec<AndroidAnnotationPoint>,
    pub from_host: bool,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidHapticsEvent {
    pub slot: u8,
    pub low_freq_motor: u16,
    pub high_freq_motor: u16,
    pub left_trigger_motor: u16,
    pub right_trigger_motor: u16,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidDiscoveredHost {
    pub host_id: String,
    pub display_name: String,
    pub primary_tcp_addr: String,
    pub udp_port: u16,
    pub wol_mac: Option<String>,
    pub link_badge: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidHostApp {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidConnectConfig {
    pub candidate_tcp_addrs: Vec<String>,
    pub udp_port: u16,
    pub pin: Option<String>,
    pub expected_host_id: Option<String>,
    pub unattended_password: Option<String>,
    pub relay_server: Option<String>,
    pub relay_key: Option<String>,
    /// `"auto"` (negotiate best), `"h264"`, `"hevc"`, or `"av1"`.
    pub codec: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Target bitrate in kbps (`0` = automatic preset/link-profile bitrate).
    pub bitrate_kbps: u32,
    pub chroma_444: bool,
    pub hdr10: bool,
    pub mute_host_speakers: bool,
    pub request_auto_unlock: bool,
    /// `"2.0"`, `"5.1"`, or `"7.1"`.
    pub audio_layout: String,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidControlPollSnapshot {
    pub telemetry: Option<AndroidTelemetrySnapshot>,
    pub permissions: AndroidSessionPermissions,
    pub control_state: AndroidControlState,
    pub privacy_black_screen: bool,
    pub displays: Vec<AndroidDisplayInfo>,
    pub active_virtual_display_id: Option<u32>,
    pub remote_clipboard_text: Option<String>,
    pub chats: Vec<AndroidChatMessage>,
    pub annotations: Vec<AndroidAnnotationEvent>,
    pub file_browser_responses: Vec<AndroidFileBrowserResponse>,
    pub file_transfer_events: Vec<AndroidFileTransferEvent>,
    pub handoff_events: Vec<AndroidControlHandoffEvent>,
    pub disconnected: bool,
    pub disconnect_reason: Option<AndroidDisconnectReason>,
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum PrismLinkFfiError {
    #[error("PIN required for host {host_name} ({fingerprint})")]
    PinRequired {
        host_name: String,
        fingerprint: String,
        unattended_password_accepted: bool,
    },
    #[error("Host operator denied connection: {reason}")]
    ApprovalDenied { reason: String },
    #[error("Connection failed: {reason}")]
    ConnectionFailed { reason: String },
    #[error("Invalid address: {reason}")]
    InvalidAddress { reason: String },
}

fn load_or_create_android_identity(storage_dir: &Path) -> IdentityKeypair {
    // A newly installed client, Host and collaboration daemon share one device identity.
    // Retain any existing client key even if an older version used separate identities.
    let _ = prismlink_plugin_core::acl::ensure_identities(storage_dir, storage_dir);
    let key_path = storage_dir.join("client_identity.key");
    if let Ok(raw) = std::fs::read(key_path)
        && let Ok(seed) = <[u8; 32]>::try_from(raw)
    {
        return IdentityKeypair::from_seed(seed);
    }
    // Never overwrite a corrupt or unreadable key.
    IdentityKeypair::generate()
}

fn load_pinned_hosts_from_dir(storage_dir: &Path) -> HashMap<SocketAddr, NodeId> {
    let mut map = HashMap::new();
    let path = storage_dir.join("pinned_hosts.txt");
    let Ok(raw) = std::fs::read_to_string(&path) else {
        return map;
    };
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if let Some((addr_s, hid_s)) = trimmed.split_once('=')
            && let Ok(addr) = addr_s.trim().parse::<SocketAddr>()
            && let Ok(hid) = parse_compact_or_full_node_id(hid_s.trim())
        {
            map.insert(addr, hid);
        }
    }
    map
}

fn save_pinned_hosts_to_dir(storage_dir: &Path, pins: &HashMap<SocketAddr, NodeId>) {
    let _ = std::fs::create_dir_all(storage_dir);
    let path = storage_dir.join("pinned_hosts.txt");
    let unique = format!(
        "pinned_hosts.txt.tmp.{}.{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    );
    let tmp_path = storage_dir.join(unique);
    let mut buf = String::new();
    let mut entries: Vec<(String, String)> = pins
        .iter()
        .map(|(a, id)| (a.to_string(), id.to_string()))
        .collect();
    entries.sort();
    for (a, id) in entries {
        buf.push_str(&a);
        buf.push('=');
        buf.push_str(&id);
        buf.push('\n');
    }
    #[cfg(unix)]
    let write_res = {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&tmp_path)
            .and_then(|mut f| {
                f.write_all(buf.as_bytes())?;
                f.sync_all()
            })
    };
    #[cfg(not(unix))]
    let write_res = std::fs::write(&tmp_path, buf.as_bytes());
    if write_res.is_ok() {
        let _ = std::fs::rename(&tmp_path, &path);
    } else {
        let _ = std::fs::remove_file(&tmp_path);
    }
}

fn parse_mac_address(raw: &str) -> Option<[u8; 6]> {
    let parts: Vec<&str> = raw
        .trim()
        .split([':', '-'])
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() != 6 {
        return None;
    }
    let mut out = [0u8; 6];
    for (dst, part) in out.iter_mut().zip(parts.iter()) {
        *dst = u8::from_str_radix(part, 16).ok()?;
    }
    Some(out)
}

type ClipboardHashSlot = Arc<Mutex<Option<([u8; 32], Instant)>>>;

// Serialize session replacement with cancellation. Never keep this guard
// while waiting for network I/O or for a Host approval decision.
#[derive(Default)]
struct DialState {
    generation: u64,
    cancel: Option<tokio::sync::oneshot::Sender<()>>,
    approval: Option<AndroidPendingApproval>,
}

impl DialState {
    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.approval = None;
        if let Some(tx) = self.cancel.take() {
            let _ = tx.send(());
        }
    }
}

#[derive(uniffi::Object)]
pub struct PrismLinkAndroidClient {
    rt: tokio::runtime::Runtime,
    identity: IdentityKeypair,
    storage_dir: Option<PathBuf>,
    session: Mutex<Option<Arc<ActiveClientSession>>>,
    /// TOFU pin map: binds `tcp_addr -> host_id` upon `PinRequired` so PIN retries cannot be MITM'd.
    pinned_hosts: Mutex<HashMap<SocketAddr, NodeId>>,
    dial: Arc<Mutex<DialState>>,
    /// Cached local UTF-8 clipboard bytes so lazy Host `RemoteFetchRequest`s always receive real data.
    local_clipboard_utf8: Arc<Mutex<Vec<u8>>>,
    /// Last remote hash + timestamp pushed into Android clipboard (2s TTL anti-loop window).
    last_clipboard_hash: ClipboardHashSlot,
    /// Inbound remote clipboard text queue polled by Android UI.
    remote_clipboard_queue: Arc<Mutex<VecDeque<String>>>,
    clipboard_stop: Mutex<Option<Arc<AtomicBool>>>,
    /// Persistent file download directory set by Android UI before or during a session (P1-6).
    file_save_dir: Mutex<Option<PathBuf>>,
}

impl PrismLinkAndroidClient {
    fn build_with_identity(identity: IdentityKeypair, storage_dir: Option<PathBuf>) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .thread_name("prismlink-android-net")
            .build()
            .expect("tokio runtime init");
        let loaded_pins = storage_dir
            .as_deref()
            .map(load_pinned_hosts_from_dir)
            .unwrap_or_default();
        Self {
            rt,
            identity,
            storage_dir,
            session: Mutex::new(None),
            pinned_hosts: Mutex::new(loaded_pins),
            dial: Arc::new(Mutex::new(DialState::default())),
            local_clipboard_utf8: Arc::new(Mutex::new(Vec::new())),
            last_clipboard_hash: Arc::new(Mutex::new(None)),
            remote_clipboard_queue: Arc::new(Mutex::new(VecDeque::new())),
            clipboard_stop: Mutex::new(None),
            file_save_dir: Mutex::new(None),
        }
    }

    fn persist_pinned_hosts(&self, pins: &HashMap<SocketAddr, NodeId>) {
        if let Some(dir) = &self.storage_dir {
            save_pinned_hosts_to_dir(dir, pins);
        }
    }

    fn spawn_clipboard_worker(&self, sess: Arc<ActiveClientSession>) {
        if let Some(prev) = self.clipboard_stop.lock().unwrap().take() {
            prev.store(true, Ordering::Release);
        }
        let stop = Arc::new(AtomicBool::new(false));
        *self.clipboard_stop.lock().unwrap() = Some(stop.clone());
        let local_cache = self.local_clipboard_utf8.clone();
        let last_hash = self.last_clipboard_hash.clone();
        let remote_q = self.remote_clipboard_queue.clone();

        self.rt.spawn(async move {
            while !stop.load(Ordering::Acquire) {
                let mut drained = false;
                while let Ok(ev) = sess.clipboard_rx.try_recv() {
                    drained = true;
                    match ev {
                        ClientClipboardEvent::RemoteOffer(meta) => {
                            if let Some(fmt) = meta.formats.iter().find(|f| {
                                (f.mime_type == "text/plain;charset=utf-8"
                                    || f.mime_type == "text/plain")
                                    && f.byte_len <= 2 * 1024 * 1024
                            }) {
                                sess.request_remote_clipboard_mime(
                                    meta.offer_id,
                                    fmt.mime_type.clone(),
                                );
                            }
                        }
                        ClientClipboardEvent::RemoteFetchRequest {
                            offer_id,
                            mime_type,
                            max_bytes,
                        } => {
                            let cached = local_cache.lock().unwrap().clone();
                            let cap = max_bytes.min(4 * 1024 * 1024) as usize;
                            if !cached.is_empty() && cached.len() <= cap {
                                sess.send_local_clipboard_data(
                                    offer_id,
                                    mime_type,
                                    Bytes::from(cached),
                                );
                            }
                        }
                        ClientClipboardEvent::RemoteFetchCompleted { data, .. } => {
                            if data.len() <= 2 * 1024 * 1024
                                && let Ok(text) = std::str::from_utf8(&data)
                            {
                                let hash = sha256_bytes(&data);
                                *last_hash.lock().unwrap() = Some((hash, Instant::now()));
                                *local_cache.lock().unwrap() = data.to_vec();
                                let mut q = remote_q.lock().unwrap();
                                if q.len() >= 16 {
                                    q.pop_front();
                                }
                                q.push_back(text.to_owned());
                            }
                        }
                        ClientClipboardEvent::RemoteFetchCancelled { .. } => {}
                    }
                }
                if !drained {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
        });
    }
}

impl Default for PrismLinkAndroidClient {
    fn default() -> Self {
        Self::build_with_identity(IdentityKeypair::generate(), None)
    }
}

#[uniffi::export]
impl PrismLinkAndroidClient {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Construct client with persistent `0600` Ed25519 identity stored inside Android `filesDir`.
    #[uniffi::constructor]
    pub fn new_with_storage_dir(storage_dir: String) -> Arc<Self> {
        let dir = PathBuf::from(&storage_dir);
        let id = load_or_create_android_identity(&dir);
        Arc::new(Self::build_with_identity(id, Some(dir)))
    }

    pub fn client_fingerprint(&self) -> String {
        self.identity.node_id().short_fingerprint()
    }

    /// Return the cryptographically verified Ed25519 `NodeId` of the active connected Host (H-3).
    pub fn connected_host_id(&self) -> Option<String> {
        self.session
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| s.host_id.to_string())
    }

    /// Return the active connected Host's advertised display name.
    pub fn connected_host_name(&self) -> Option<String> {
        self.session
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| s.host_name.clone())
    }

    pub fn pending_approval(&self) -> Option<AndroidPendingApproval> {
        self.dial.lock().unwrap().approval.clone()
    }

    pub fn cancel_connect(&self) {
        self.dial.lock().unwrap().invalidate();
    }

    pub fn notify_network_changed(&self) {
        let current = self.session.lock().unwrap();
        if let Some(session) = current.as_ref().filter(|s| !s.is_disconnected()) {
            session.notify_network_changed();
        }
    }

    pub fn is_disconnected(&self) -> bool {
        self.session
            .lock()
            .unwrap()
            .as_ref()
            .is_none_or(|s| s.is_disconnected())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn connect_lan(
        &self,
        host_tcp_addr: String,
        udp_port: u16,
        pin: Option<String>,
        expected_host_id: Option<String>,
        unattended_password: Option<String>,
        codec: String,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Result<String, PrismLinkFfiError> {
        self.connect_candidates(
            vec![host_tcp_addr],
            udp_port,
            pin,
            expected_host_id,
            unattended_password,
            None,
            None,
            codec,
            width,
            height,
            fps,
        )
    }

    /// Connect using Happy Eyeballs across multiple candidate TCP endpoints (LAN / Tailscale)
    /// plus optional `prismlink-relay` fallback. Preserves whitespace in `unattended_password`.
    #[allow(clippy::too_many_arguments)]
    pub fn connect_candidates(
        &self,
        candidate_tcp_addrs: Vec<String>,
        udp_port: u16,
        pin: Option<String>,
        expected_host_id: Option<String>,
        unattended_password: Option<String>,
        relay_server: Option<String>,
        relay_key: Option<String>,
        codec: String,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Result<String, PrismLinkFfiError> {
        self.connect_with_config(AndroidConnectConfig {
            candidate_tcp_addrs,
            udp_port,
            pin,
            expected_host_id,
            unattended_password,
            relay_server,
            relay_key,
            codec,
            width,
            height,
            fps,
            bitrate_kbps: 0,
            chroma_444: false,
            hdr10: false,
            mute_host_speakers: false,
            request_auto_unlock: false,
            audio_layout: "2.0".to_owned(),
        })
    }

    /// Connect using full typed stream parameters (honors explicit codec, bitrate, 4:4:4, HDR10,
    /// host speaker mute, and surround audio layout).
    pub fn connect_with_config(
        &self,
        config: AndroidConnectConfig,
    ) -> Result<String, PrismLinkFfiError> {
        self.dial_with_config(config, false)
    }

    /// Resume only a dropped session. Keep the credentials in Rust and use
    /// the verified HostID even when a different candidate address wins.
    pub fn reconnect_with_config(
        &self,
        config: AndroidConnectConfig,
    ) -> Result<String, PrismLinkFfiError> {
        self.dial_with_config(config, true)
    }
}

impl PrismLinkAndroidClient {
    fn stop_session(&self) {
        if let Some(stop) = self.clipboard_stop.lock().unwrap().take() {
            stop.store(true, Ordering::Release);
        }
        if let Some(sess) = self.session.lock().unwrap().take() {
            sess.disconnect();
        }
    }

    fn dial_with_config(
        &self,
        config: AndroidConnectConfig,
        reconnect: bool,
    ) -> Result<String, PrismLinkFfiError> {
        let mut dial = self.dial.lock().unwrap();
        if !reconnect {
            dial.invalidate();
            self.stop_session();
        }

        let mut parsed_addrs = Vec::new();
        for raw in &config.candidate_tcp_addrs {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let addr: SocketAddr =
                trimmed
                    .parse()
                    .map_err(|e| PrismLinkFfiError::InvalidAddress {
                        reason: format!("{trimmed}: {e}"),
                    })?;
            parsed_addrs.push(addr);
        }

        let relay_srv = config
            .relay_server
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let relay_k = config
            .relay_key
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

        if parsed_addrs.is_empty() && relay_srv.is_none() {
            return Err(PrismLinkFfiError::InvalidAddress {
                reason: "at least one candidate address or relay server is required".to_owned(),
            });
        }

        let explicit_pin = match config
            .expected_host_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw) => Some(parse_compact_or_full_node_id(raw).map_err(|e| {
                PrismLinkFfiError::InvalidAddress {
                    reason: format!("invalid expected_host_id '{raw}': {e}"),
                }
            })?),
            None => None,
        };

        let codec_norm = config.codec.trim().to_ascii_lowercase();
        let (parsed_codec, prefer_auto_codec) = match codec_norm.as_str() {
            "h264" | "avc" => (VideoCodec::H264, false),
            "hevc" | "h265" => (VideoCodec::Hevc, false),
            "av1" => (VideoCodec::Av1, false),
            _ => (VideoCodec::Hevc, true),
        };
        let audio_layout = match config.audio_layout.trim().to_ascii_lowercase().as_str() {
            "5.1" | "51" | "surround51" => AudioChannelLayout::Surround51,
            "7.1" | "71" | "surround71" => AudioChannelLayout::Surround71,
            _ => AudioChannelLayout::Stereo20,
        };
        let preset = if config.chroma_444 {
            ScenePreset::Studio444
        } else {
            ScenePreset::FpsEsports
        };

        let primary_addr = parsed_addrs
            .first()
            .copied()
            .unwrap_or_else(|| SocketAddr::from(([127, 0, 0, 1], 48989)));
        let mut opts = ConnectOptions::direct_lan(primary_addr, config.udp_port, preset);
        opts.device_policy_path = self
            .storage_dir
            .as_ref()
            .map(|d| d.join("paired_devices.toml"));
        opts.candidates = parsed_addrs
            .iter()
            .map(|&tcp_addr| {
                let is_tailscale = match tcp_addr.ip() {
                    std::net::IpAddr::V4(v4) => {
                        let o = v4.octets();
                        o[0] == 100 && (64..=127).contains(&o[1])
                    }
                    _ => false,
                };
                CandidateEndpoint {
                    source: if is_tailscale {
                        EndpointSource::Tailscale
                    } else {
                        EndpointSource::StaticManual
                    },
                    tcp_addr,
                    udp_addr: SocketAddr::new(tcp_addr.ip(), config.udp_port),
                    tailscale_derp_region: None,
                }
            })
            .collect();
        opts.client_name = "PrismLink-Android".to_owned();
        opts.preferred_codec = parsed_codec;
        opts.prefer_auto_codec = prefer_auto_codec;
        opts.preferred_audio_layout = audio_layout;
        opts.target_width = config.width.clamp(640, 3840) & !1;
        opts.target_height = config.height.clamp(360, 2160) & !1;
        opts.target_fps = config.fps.clamp(30, 120);
        opts.bitrate_kbps =
            (config.bitrate_kbps > 0).then_some(config.bitrate_kbps.clamp(1_000, 150_000));
        opts.prefer_yuv444 = config.chroma_444;
        opts.prefer_hdr10 = config.hdr10;
        opts.mute_host_speakers = config.mute_host_speakers;
        opts.request_auto_unlock = config.request_auto_unlock;
        opts.expected_host_id = explicit_pin.or_else(|| {
            let map = self.pinned_hosts.lock().unwrap();
            parsed_addrs.iter().find_map(|a| map.get(a).copied())
        });
        opts.pairing_pin = config
            .pin
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        // NEVER `.trim()` passwords: leading/trailing whitespace is valid password entropy.
        opts.unattended_password = config.unattended_password.filter(|s| !s.is_empty());
        opts.relay_server = relay_srv;
        opts.relay_key = relay_k;
        if let Some(custom_dir) = self.file_save_dir.lock().unwrap().clone() {
            opts.file_save_dir = custom_dir;
        } else if let Some(dir) = &self.storage_dir {
            opts.file_save_dir = dir.join("downloads");
        }

        if reconnect {
            let current = self.session.lock().unwrap();
            let Some(previous) = current.as_ref().filter(|s| {
                dial.cancel.is_none()
                    && s.is_disconnected()
                    && s.disconnect_reason().is_none_or(|r| r.allow_reconnect)
                    && explicit_pin == Some(s.host_id)
            }) else {
                return Err(PrismLinkFfiError::ConnectionFailed {
                    reason: "no matching interrupted session to resume".to_owned(),
                });
            };
            opts.pairing_pin = None;
            (opts.resume_session_id, opts.resume_token) = previous.resume_credentials();
            dial.invalidate();
        }
        let my_gen = dial.generation;
        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
        dial.cancel = Some(cancel_tx);
        drop(dial);
        let progress_state = self.dial.clone();

        let progress_task = self.rt.spawn(async move {
            while let Some(ev) = progress_rx.recv().await {
                match ev {
                    ConnectProgressEvent::PendingApproval {
                        host_name,
                        detail,
                        timeout_secs,
                    } => {
                        let mut dial = progress_state.lock().unwrap();
                        if dial.generation != my_gen || dial.cancel.is_none() {
                            return;
                        }
                        dial.approval = Some(AndroidPendingApproval {
                            host_name,
                            detail,
                            timeout_secs,
                        });
                    }
                }
            }
        });

        let outcome = self.rt.block_on(async {
            tokio::select! {
                res = connect_to_host_with_progress(&self.identity, opts, Some(progress_tx)) => Some(res),
                _ = cancel_rx => None,
            }
        });
        progress_task.abort();
        let mut dial = self.dial.lock().unwrap();
        if dial.generation == my_gen {
            dial.cancel = None;
            dial.approval = None;
        }

        let Some(res) = outcome else {
            return Err(PrismLinkFfiError::ConnectionFailed {
                reason: "cancelled by user".to_owned(),
            });
        };

        if dial.generation != my_gen {
            if let Ok(ConnectOutcome::Connected(sess)) = res {
                sess.disconnect();
            }
            return Err(PrismLinkFfiError::ConnectionFailed {
                reason: "superseded by newer connect".to_owned(),
            });
        }

        match res {
            Ok(ConnectOutcome::Connected(sess)) => {
                {
                    let mut pins = self.pinned_hosts.lock().unwrap();
                    pins.insert(sess.host_tcp_addr, sess.host_id);
                    for a in &parsed_addrs {
                        pins.insert(*a, sess.host_id);
                    }
                    self.persist_pinned_hosts(&pins);
                }
                let negotiated = format!("{:?}", sess.negotiated_codec).to_ascii_lowercase();
                let sess_arc: Arc<ActiveClientSession> = Arc::from(sess);
                self.spawn_clipboard_worker(sess_arc.clone());
                *self.session.lock().unwrap() = Some(sess_arc);
                Ok(negotiated)
            }
            Ok(ConnectOutcome::PinRequired {
                host_id,
                host_name,
                host_fingerprint,
                unattended_password_accepted,
            }) => {
                // Only pin in-memory for the immediate PIN retry — do NOT persist unverified
                // TOFU pins to disk before authentication succeeds (H-3).
                let mut pins = self.pinned_hosts.lock().unwrap();
                for a in &parsed_addrs {
                    pins.insert(*a, host_id);
                }
                Err(PrismLinkFfiError::PinRequired {
                    host_name,
                    fingerprint: host_fingerprint,
                    unattended_password_accepted,
                })
            }
            Err(prismlink_client_core::ClientError::ApprovalDenied(reason)) => {
                Err(PrismLinkFfiError::ApprovalDenied { reason })
            }
            Err(e) => Err(PrismLinkFfiError::ConnectionFailed {
                reason: e.to_string(),
            }),
        }
    }
}

#[uniffi::export]
impl PrismLinkAndroidClient {
    pub fn displays(&self) -> Vec<AndroidDisplayInfo> {
        let guard = self.session.lock().unwrap();
        let Some(sess) = guard.as_ref() else {
            return Vec::new();
        };
        sess.negotiated
            .displays
            .iter()
            .map(|d| AndroidDisplayInfo {
                display_id: d.display_id,
                name: d.name.clone(),
                width: d.width,
                height: d.height,
                refresh_mhz: d.refresh_mhz,
                primary: d.primary,
            })
            .collect()
    }

    pub fn switch_display(&self, display_id: u32) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.active_video_config.write().unwrap().display_id = display_id;
            sess.switch_display(display_id);
        }
    }

    pub fn apps(&self) -> Vec<AndroidHostApp> {
        let guard = self.session.lock().unwrap();
        let Some(sess) = guard.as_ref() else {
            return Vec::new();
        };
        sess.negotiated
            .apps
            .iter()
            .map(|a| AndroidHostApp {
                id: a.id.clone(),
                name: a.name.clone(),
            })
            .collect()
    }

    pub fn reconfigure_stream(&self, width: u32, height: u32, fps: u32, bitrate_kbps: u32) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            let mut vcfg = sess.active_video_config.read().unwrap().clone();
            vcfg.width = width.clamp(640, 3840) & !1;
            vcfg.height = height.clamp(360, 2160) & !1;
            vcfg.fps = fps.clamp(30, 120);
            if bitrate_kbps > 0 {
                vcfg.target_bitrate_kbps = bitrate_kbps.clamp(1_000, 150_000);
            }
            sess.reconfigure_stream(ScenePreset::FpsEsports, vcfg, None);
        }
    }

    pub fn set_host_audio_mute(&self, muted: bool) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.set_host_audio_mute(muted);
        }
    }

    pub fn create_virtual_display(&self, width: u32, height: u32, fps: u32) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.create_virtual_display(
                width.clamp(640, 3840) & !1,
                height.clamp(360, 2160) & !1,
                fps.clamp(30, 120).saturating_mul(1000),
                false,
            );
        }
    }

    pub fn destroy_virtual_display(&self, display_id: u32) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.destroy_virtual_display(display_id);
        }
    }

    pub fn active_virtual_display_id(&self) -> Option<u32> {
        self.session
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|s| *s.active_virtual_display_id.read().unwrap())
    }

    pub fn session_permissions(&self) -> AndroidSessionPermissions {
        let guard = self.session.lock().unwrap();
        let perms = guard
            .as_ref()
            .map(|s| *s.session_permissions.read().unwrap())
            .unwrap_or_default();
        AndroidSessionPermissions {
            allow_keyboard_mouse: perms.allow_keyboard_mouse,
            allow_gamepad: perms.allow_gamepad,
            allow_clipboard: perms.allow_clipboard,
            allow_file_transfer: perms.allow_file_transfer,
            allow_remote_power: perms.allow_remote_power,
            view_only: perms.view_only,
        }
    }

    pub fn privacy_status(&self) -> AndroidPrivacyStatus {
        let guard = self.session.lock().unwrap();
        let st = guard
            .as_ref()
            .map(|s| s.privacy_status.read().unwrap().clone())
            .unwrap_or_default();
        AndroidPrivacyStatus {
            black_screen: st.black_screen,
            lock_physical_input: st.lock_physical_input,
            supported: st.supported,
            detail: st.detail,
        }
    }

    pub fn set_privacy_mode(&self, black_screen: bool, lock_physical_input: bool) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.set_privacy_mode(black_screen, lock_physical_input);
        }
    }

    pub fn send_special_key(&self, action: String) {
        let act = match action.to_ascii_lowercase().as_str() {
            "ctrl_alt_del" => proto::SpecialKeyAction::CtrlAltDel,
            "alt_f4" => proto::SpecialKeyAction::AltF4,
            "win_key" | "win_super" => proto::SpecialKeyAction::WinSuper,
            "esc" => proto::SpecialKeyAction::Esc,
            "android_back" => proto::SpecialKeyAction::AndroidBack,
            "android_home" => proto::SpecialKeyAction::AndroidHome,
            "android_recents" => proto::SpecialKeyAction::AndroidRecents,
            "android_power" => proto::SpecialKeyAction::AndroidPower,
            "android_volume_up" => proto::SpecialKeyAction::AndroidVolumeUp,
            "android_volume_down" => proto::SpecialKeyAction::AndroidVolumeDown,
            "android_notifications" => proto::SpecialKeyAction::AndroidNotifications,
            "android_toggle_screen_off" => proto::SpecialKeyAction::AndroidToggleScreenOff,
            _ => return,
        };
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.send_special_key(act);
        }
    }

    pub fn connected_host_platform(&self) -> String {
        let guard = self.session.lock().unwrap();
        match guard.as_ref().map(|s| s.host_platform) {
            Some(proto::PlatformOs::Android) => "android".into(),
            Some(proto::PlatformOs::Linux) => "linux".into(),
            Some(proto::PlatformOs::Windows) => "windows".into(),
            Some(proto::PlatformOs::Macos) => "macos".into(),
            _ => "unknown".into(),
        }
    }

    pub fn send_remote_power(&self, action: String, dry_run: bool) {
        let act = match action.to_ascii_lowercase().as_str() {
            "lock" => proto::RemotePowerAction::Lock,
            "sleep" => proto::RemotePowerAction::Sleep,
            "restart" => proto::RemotePowerAction::Restart,
            "shutdown" => proto::RemotePowerAction::Shutdown,
            _ => return,
        };
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.send_remote_power(act, dry_run);
        }
    }

    pub fn set_file_save_dir(&self, dir: String) {
        let trimmed = dir.trim();
        if trimmed.is_empty() {
            return;
        }
        let path = PathBuf::from(trimmed);
        *self.file_save_dir.lock().unwrap() = Some(path.clone());
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.set_file_save_dir(path);
        }
    }

    pub fn file_browser_list(&self, path: String) -> u64 {
        self.session
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| s.list_remote_dir(path))
            .unwrap_or(0)
    }

    pub fn file_browser_mkdir(&self, path: String) -> u64 {
        self.session
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| s.remote_mkdir(path))
            .unwrap_or(0)
    }

    pub fn file_browser_delete(&self, path: String) -> u64 {
        self.session
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| s.remote_delete(path))
            .unwrap_or(0)
    }

    pub fn file_browser_download(&self, path: String) -> u64 {
        // Offers have no request ID. A browser request must not grant permission
        // for unrelated host pushes. Prompt mode delegates each offer to the UI.
        self.session
            .lock()
            .unwrap()
            .as_ref()
            .map(|s| s.download_remote_path(path))
            .unwrap_or(0)
    }

    pub fn respond_incoming_file_offer(&self, transfer_id: u64, accept: bool) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.respond_incoming_file_offer(transfer_id, accept);
        }
    }

    pub fn cancel_file_transfer(&self, transfer_id: u64) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.cancel_file_transfer(transfer_id);
        }
    }

    pub fn upload_file(&self, local_path: String, remote_dir: String) -> u64 {
        let guard = self.session.lock().unwrap();
        let Some(sess) = guard.as_ref() else {
            return 0;
        };
        if remote_dir.is_empty() {
            sess.send_file(PathBuf::from(local_path), 20)
        } else {
            sess.send_file_to_dir(PathBuf::from(local_path), remote_dir, 20)
        }
    }

    pub fn poll_file_browser_response(&self) -> Option<AndroidFileBrowserResponse> {
        let sess = self.session.lock().unwrap().clone()?;
        let resp = sess.file_browser_rx.try_recv().ok()?;
        let op = match resp.op {
            ClientFileBrowserOp::List => "list",
            ClientFileBrowserOp::Mkdir => "mkdir",
            ClientFileBrowserOp::Delete => "delete",
            ClientFileBrowserOp::Download => "download",
            ClientFileBrowserOp::Unspecified => "unknown",
        }
        .to_owned();
        Some(AndroidFileBrowserResponse {
            request_id: resp.request_id,
            op,
            ok: resp.ok,
            current_path: resp.current_path,
            root_label: resp.root_label,
            error: resp.error,
            entries: resp
                .entries
                .into_iter()
                .map(|e| AndroidFileEntry {
                    name: e.name,
                    rel_path: e.rel_path,
                    is_dir: e.is_dir,
                    size_bytes: e.size_bytes,
                    modified_unix_secs: e.modified_unix_secs,
                })
                .collect(),
        })
    }

    pub fn poll_file_transfer_event(&self) -> Option<AndroidFileTransferEvent> {
        let sess = self.session.lock().unwrap().clone()?;
        let ev = sess.file_event_rx.try_recv().ok()?;
        Some(match ev {
            ClientFileTransferEvent::PendingOffer {
                transfer_id,
                filename,
                total_bytes,
            } => AndroidFileTransferEvent {
                transfer_id,
                direction: "download".to_owned(),
                filename,
                bytes_transferred: 0,
                total_bytes,
                status: "pending".to_owned(),
                detail: String::new(),
            },
            ClientFileTransferEvent::Started {
                transfer_id,
                direction,
                filename,
                total_bytes,
            } => AndroidFileTransferEvent {
                transfer_id,
                direction,
                filename,
                bytes_transferred: 0,
                total_bytes,
                status: "active".to_owned(),
                detail: String::new(),
            },
            ClientFileTransferEvent::Progress {
                transfer_id,
                direction,
                filename,
                transferred_bytes,
                total_bytes,
            } => AndroidFileTransferEvent {
                transfer_id,
                direction,
                filename,
                bytes_transferred: transferred_bytes,
                total_bytes,
                status: "active".to_owned(),
                detail: String::new(),
            },
            ClientFileTransferEvent::Completed {
                transfer_id,
                direction,
                filename,
                saved_path,
                ..
            } => AndroidFileTransferEvent {
                transfer_id,
                direction,
                filename,
                bytes_transferred: 0,
                total_bytes: 0,
                status: "completed".to_owned(),
                detail: saved_path,
            },
            ClientFileTransferEvent::Failed {
                transfer_id,
                direction,
                filename,
                reason,
            } => AndroidFileTransferEvent {
                transfer_id,
                direction,
                filename,
                bytes_transferred: 0,
                total_bytes: 0,
                status: "failed".to_owned(),
                detail: reason,
            },
        })
    }

    pub fn send_chat(&self, text: String) -> Option<AndroidChatMessage> {
        let sess = self.session.lock().unwrap().clone()?;
        let msg = sess.send_chat_message(text);
        Some(AndroidChatMessage {
            message_id: msg.message_id,
            sender_name: msg.sender_name,
            from_host: msg.from_host,
            text: msg.text,
            timestamp_unix: msg.timestamp_unix,
        })
    }

    pub fn poll_chat(&self) -> Option<AndroidChatMessage> {
        let sess = self.session.lock().unwrap().clone()?;
        let msg = sess.chat_rx.try_recv().ok()?;
        Some(AndroidChatMessage {
            message_id: msg.message_id,
            sender_name: msg.sender_name,
            from_host: msg.from_host,
            text: msg.text,
            timestamp_unix: msg.timestamp_unix,
        })
    }

    pub fn send_annotation(&self, ev: AndroidAnnotationEvent) {
        let action = match ev.action.to_ascii_lowercase().as_str() {
            "laser" => ClientAnnotationAction::Laser,
            "undo" => ClientAnnotationAction::Undo,
            "clear" => ClientAnnotationAction::Clear,
            _ => ClientAnnotationAction::Stroke,
        };
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.send_annotation(ClientAnnotationEvent {
                stroke_id: ev.stroke_id,
                action,
                display_id: ev.display_id,
                color_argb: ev.color_argb,
                stroke_width: ev.stroke_width,
                points: ev.points.into_iter().map(|p| (p.x, p.y)).collect(),
                from_host: false,
            });
        }
    }

    pub fn poll_annotation(&self) -> Option<AndroidAnnotationEvent> {
        let sess = self.session.lock().unwrap().clone()?;
        let ev = sess.annotation_rx.try_recv().ok()?;
        let action = match ev.action {
            ClientAnnotationAction::Laser => "laser",
            ClientAnnotationAction::Undo => "undo",
            ClientAnnotationAction::Clear => "clear",
            _ => "stroke",
        }
        .to_owned();
        Some(AndroidAnnotationEvent {
            stroke_id: ev.stroke_id,
            action,
            display_id: ev.display_id,
            color_argb: ev.color_argb,
            stroke_width: ev.stroke_width,
            points: ev
                .points
                .into_iter()
                .map(|(x, y)| AndroidAnnotationPoint { x, y })
                .collect(),
            from_host: ev.from_host,
        })
    }

    pub fn poll_haptics(&self) -> Option<AndroidHapticsEvent> {
        let sess = self.session.lock().unwrap().clone()?;
        let ev = sess.haptics_rx.try_recv().ok()?;
        Some(AndroidHapticsEvent {
            slot: ev.slot,
            low_freq_motor: ev.low_freq_motor,
            high_freq_motor: ev.high_freq_motor,
            left_trigger_motor: ev.left_trigger_motor,
            right_trigger_motor: ev.right_trigger_motor,
        })
    }

    /// Discover PrismLink Hosts on the local LAN via mDNS (`_prismlink._tcp.local.`).
    pub fn discover_lan_hosts(&self, timeout_ms: u32) -> Vec<AndroidDiscoveredHost> {
        let dur = Duration::from_millis(u64::from(timeout_ms.clamp(300, 4000)));
        self.rt.block_on(async {
            let mut agg = DiscoveryAggregator::new();
            agg.add_provider(Arc::new(MdnsDiscoveryProvider::new(dur)));
            let hosts = agg.discover_all().await;
            let mut out = Vec::new();
            for h in hosts {
                let mut usable: Vec<CandidateEndpoint> = h
                    .endpoints
                    .into_iter()
                    .filter(|ep| prismlink_net::is_usable_mdns_ip(ep.tcp_addr.ip()))
                    .collect();
                usable.sort_by_key(|ep| prismlink_net::mdns_ip_sort_key(ep.tcp_addr.ip()));
                if usable.is_empty() {
                    continue;
                }
                // For multi-homed hosts (e.g. LAN + virtual bridge), pick the actively reachable LAN IP.
                let ep = if usable.len() > 1 {
                    match prismlink_net::PathProber::new(Duration::from_millis(250))
                        .with_expected_host_id(Some(h.host_id))
                        .probe_and_select(&usable)
                        .await
                    {
                        Ok(sel) => sel.winner.endpoint,
                        Err(_) => usable.remove(0),
                    }
                } else {
                    usable.remove(0)
                };
                let mac = h.wol_mac.map(|m| {
                    format!(
                        "{:02X}:{:02X}:{:02X}:{:02X}:{:02X}:{:02X}",
                        m[0], m[1], m[2], m[3], m[4], m[5]
                    )
                });
                out.push(AndroidDiscoveredHost {
                    host_id: h.host_id.to_string(),
                    display_name: h.display_name,
                    primary_tcp_addr: ep.tcp_addr.to_string(),
                    udp_port: ep.udp_addr.port(),
                    wol_mac: mac,
                    link_badge: "LAN".to_owned(),
                });
            }
            out
        })
    }

    /// Send a Layer-2 Wake-on-LAN magic packet to wake a sleeping Host.
    pub fn wake_host_wol(&self, mac_colon_hex: String) -> Result<(), PrismLinkFfiError> {
        let mac =
            parse_mac_address(&mac_colon_hex).ok_or_else(|| PrismLinkFfiError::InvalidAddress {
                reason: format!("invalid MAC address '{mac_colon_hex}'"),
            })?;
        self.rt
            .block_on(wake_host_wol(mac))
            .map_err(|e| PrismLinkFfiError::ConnectionFailed {
                reason: e.to_string(),
            })
    }

    pub fn poll_video_frame(&self, timeout_ms: u32) -> Option<AndroidVideoFrame> {
        let Some(sess) = self.session.lock().unwrap().clone() else {
            if timeout_ms > 0 {
                std::thread::sleep(Duration::from_millis(u64::from(timeout_ms).min(50)));
            }
            return None;
        };
        let codec_str = format!("{:?}", sess.negotiated_codec).to_ascii_lowercase();
        let rx = sess.video_rx.clone();

        let vf = if timeout_ms == 0 {
            rx.try_recv().ok()?
        } else {
            rx.recv_timeout(Duration::from_millis(u64::from(timeout_ms)))
                .ok()?
        };
        let (width, height) = {
            let vcfg = sess.active_video_config.read().unwrap();
            (vcfg.width, vcfg.height)
        };
        Some(AndroidVideoFrame {
            frame_id: vf.frame_id,
            timestamp_us: vf.timestamp_us,
            is_idr: vf.is_idr,
            codec: codec_str,
            width,
            height,
            payload: vf.payload.to_vec(),
        })
    }

    pub fn poll_audio_pcm(&self) -> Option<AndroidAudioFrame> {
        let sess = self.session.lock().unwrap().clone()?;
        let pcm = sess.audio_rx.try_recv().ok()?;
        let mut pcm_f32_le = Vec::with_capacity(pcm.samples.len().saturating_mul(4));
        for s in pcm.samples {
            pcm_f32_le.extend_from_slice(&s.to_le_bytes());
        }
        Some(AndroidAudioFrame {
            sample_rate_hz: pcm.sample_rate_hz,
            channels: pcm.channels,
            pcm_f32_le,
        })
    }

    /// Blocking audio PCM receive so the Android audio coroutine parks inside crossbeam instead of
    /// waking up at 250 Hz via `delay(4)` polling.
    pub fn poll_audio_pcm_blocking(&self, timeout_ms: u32) -> Option<AndroidAudioFrame> {
        let Some(sess) = self.session.lock().unwrap().clone() else {
            if timeout_ms > 0 {
                std::thread::sleep(Duration::from_millis(u64::from(timeout_ms).min(50)));
            }
            return None;
        };
        let pcm = if timeout_ms == 0 {
            sess.audio_rx.try_recv().ok()?
        } else {
            sess.audio_rx
                .recv_timeout(Duration::from_millis(u64::from(timeout_ms).min(50)))
                .ok()?
        };
        let mut pcm_f32_le = Vec::with_capacity(pcm.samples.len().saturating_mul(4));
        for s in pcm.samples {
            pcm_f32_le.extend_from_slice(&s.to_le_bytes());
        }
        Some(AndroidAudioFrame {
            sample_rate_hz: pcm.sample_rate_hz,
            channels: pcm.channels,
            pcm_f32_le,
        })
    }

    /// Batched control-plane snapshot: collapses 13 per-tick UniFFI calls into 1 FFI crossing.
    pub fn poll_control_snapshot(&self, include_telemetry: bool) -> AndroidControlPollSnapshot {
        let Some(sess) = self.session.lock().unwrap().clone() else {
            return AndroidControlPollSnapshot {
                telemetry: None,
                permissions: AndroidSessionPermissions {
                    allow_keyboard_mouse: true,
                    allow_gamepad: true,
                    allow_clipboard: true,
                    allow_file_transfer: true,
                    allow_remote_power: false,
                    view_only: false,
                },
                control_state: AndroidControlState {
                    controller_session_id: 0,
                    controller_name: String::new(),
                    is_controller: true,
                    connected_clients: 0,
                    observer_count: 0,
                    handoff_available: false,
                    pending_handoff_request_id: 0,
                    pending_requester_name: String::new(),
                },
                privacy_black_screen: false,
                displays: Vec::new(),
                active_virtual_display_id: None,
                remote_clipboard_text: self.remote_clipboard_queue.lock().unwrap().pop_front(),
                chats: Vec::new(),
                annotations: Vec::new(),
                file_browser_responses: Vec::new(),
                file_transfer_events: Vec::new(),
                handoff_events: Vec::new(),
                disconnected: true,
                disconnect_reason: None,
            };
        };

        let telemetry = if include_telemetry {
            let mut tel = sess.telemetry.write().unwrap();
            let r = tel.throttled_readout(Instant::now());
            let link_label = match tel.link_kind {
                LinkProfileKind::LanDirect => "LAN Direct",
                LinkProfileKind::TailscaleP2p => "Tailscale P2P",
                LinkProfileKind::RelayP2p => "Relay P2P",
                LinkProfileKind::TailscaleDerp => "Tailscale DERP",
                LinkProfileKind::RelayTunnel => "Relay Tunnel",
            }
            .to_owned();
            Some(AndroidTelemetrySnapshot {
                link_label,
                rtt_ms: r.waterfall.network_rtt_ms,
                fps: r.fps,
                bitrate_mbps: r.bitrate_mbps,
                packet_loss_pct: r.packet_loss_percent,
                fec_recovered: r.fec_recovered_shards,
                max_udp_payload_bytes: tel.max_udp_payload_bytes.min(usize::from(u16::MAX)) as u16,
                aec_backend: sess.aec_backend_name().to_owned(),
            })
        } else {
            None
        };

        let perms_raw = *sess.session_permissions.read().unwrap();
        let permissions = AndroidSessionPermissions {
            allow_keyboard_mouse: perms_raw.allow_keyboard_mouse,
            allow_gamepad: perms_raw.allow_gamepad,
            allow_clipboard: perms_raw.allow_clipboard,
            allow_file_transfer: perms_raw.allow_file_transfer,
            allow_remote_power: perms_raw.allow_remote_power,
            view_only: perms_raw.view_only,
        };

        let st = sess.control_state();
        let control_state = AndroidControlState {
            controller_session_id: st.controller_session_id,
            controller_name: st.controller_name,
            is_controller: st.your_role == ClientControlRole::Controller,
            connected_clients: st.connected_clients,
            observer_count: st.observer_count,
            handoff_available: st.handoff_available,
            pending_handoff_request_id: st.pending_handoff_request_id,
            pending_requester_name: st.pending_requester_name,
        };

        let privacy_black_screen = sess.privacy_status.read().unwrap().black_screen;
        let displays = sess
            .negotiated
            .displays
            .iter()
            .map(|d| AndroidDisplayInfo {
                display_id: d.display_id,
                name: d.name.clone(),
                width: d.width,
                height: d.height,
                refresh_mhz: d.refresh_mhz,
                primary: d.primary,
            })
            .collect();
        let active_virtual_display_id = *sess.active_virtual_display_id.read().unwrap();
        let remote_clipboard_text = self.remote_clipboard_queue.lock().unwrap().pop_front();

        let mut chats = Vec::new();
        while let Ok(msg) = sess.chat_rx.try_recv() {
            chats.push(AndroidChatMessage {
                message_id: msg.message_id,
                sender_name: msg.sender_name,
                from_host: msg.from_host,
                text: msg.text,
                timestamp_unix: msg.timestamp_unix,
            });
        }

        let mut annotations = Vec::new();
        while let Ok(ev) = sess.annotation_rx.try_recv() {
            let action = match ev.action {
                ClientAnnotationAction::Laser => "laser",
                ClientAnnotationAction::Undo => "undo",
                ClientAnnotationAction::Clear => "clear",
                _ => "stroke",
            }
            .to_owned();
            annotations.push(AndroidAnnotationEvent {
                stroke_id: ev.stroke_id,
                action,
                display_id: ev.display_id,
                color_argb: ev.color_argb,
                stroke_width: ev.stroke_width,
                points: ev
                    .points
                    .into_iter()
                    .map(|(x, y)| AndroidAnnotationPoint { x, y })
                    .collect(),
                from_host: ev.from_host,
            });
        }

        let mut file_browser_responses = Vec::new();
        while let Ok(resp) = sess.file_browser_rx.try_recv() {
            let op = match resp.op {
                ClientFileBrowserOp::List => "list",
                ClientFileBrowserOp::Mkdir => "mkdir",
                ClientFileBrowserOp::Delete => "delete",
                ClientFileBrowserOp::Download => "download",
                ClientFileBrowserOp::Unspecified => "unknown",
            }
            .to_owned();
            file_browser_responses.push(AndroidFileBrowserResponse {
                request_id: resp.request_id,
                op,
                ok: resp.ok,
                current_path: resp.current_path,
                root_label: resp.root_label,
                error: resp.error,
                entries: resp
                    .entries
                    .into_iter()
                    .map(|e| AndroidFileEntry {
                        name: e.name,
                        rel_path: e.rel_path,
                        is_dir: e.is_dir,
                        size_bytes: e.size_bytes,
                        modified_unix_secs: e.modified_unix_secs,
                    })
                    .collect(),
            });
        }

        let mut file_transfer_events = Vec::new();
        while let Ok(ev) = sess.file_event_rx.try_recv() {
            file_transfer_events.push(match ev {
                ClientFileTransferEvent::PendingOffer {
                    transfer_id,
                    filename,
                    total_bytes,
                } => AndroidFileTransferEvent {
                    transfer_id,
                    direction: "download".to_owned(),
                    filename,
                    bytes_transferred: 0,
                    total_bytes,
                    status: "pending".to_owned(),
                    detail: String::new(),
                },
                ClientFileTransferEvent::Started {
                    transfer_id,
                    direction,
                    filename,
                    total_bytes,
                } => AndroidFileTransferEvent {
                    transfer_id,
                    direction,
                    filename,
                    bytes_transferred: 0,
                    total_bytes,
                    status: "active".to_owned(),
                    detail: String::new(),
                },
                ClientFileTransferEvent::Progress {
                    transfer_id,
                    direction,
                    filename,
                    transferred_bytes,
                    total_bytes,
                } => AndroidFileTransferEvent {
                    transfer_id,
                    direction,
                    filename,
                    bytes_transferred: transferred_bytes,
                    total_bytes,
                    status: "active".to_owned(),
                    detail: String::new(),
                },
                ClientFileTransferEvent::Completed {
                    transfer_id,
                    direction,
                    filename,
                    saved_path,
                    ..
                } => AndroidFileTransferEvent {
                    transfer_id,
                    direction,
                    filename,
                    bytes_transferred: 0,
                    total_bytes: 0,
                    status: "completed".to_owned(),
                    detail: saved_path,
                },
                ClientFileTransferEvent::Failed {
                    transfer_id,
                    direction,
                    filename,
                    reason,
                } => AndroidFileTransferEvent {
                    transfer_id,
                    direction,
                    filename,
                    bytes_transferred: 0,
                    total_bytes: 0,
                    status: "failed".to_owned(),
                    detail: reason,
                },
            });
        }

        let mut handoff_events = Vec::new();
        while let Ok(hev) = sess.control_handoff_rx.try_recv() {
            handoff_events.push(match hev {
                ClientControlHandoffEvent::IncomingRequest {
                    request_id,
                    requester_name,
                    reason,
                    timeout_secs,
                    ..
                } => AndroidControlHandoffEvent {
                    kind: "incoming_request".to_owned(),
                    request_id,
                    requester_name,
                    approved: false,
                    new_controller_name: String::new(),
                    reason,
                    timeout_secs,
                },
                ClientControlHandoffEvent::Result {
                    request_id,
                    approved,
                    new_controller_name,
                    reason,
                    ..
                } => AndroidControlHandoffEvent {
                    kind: "result".to_owned(),
                    request_id,
                    requester_name: String::new(),
                    approved,
                    new_controller_name,
                    reason,
                    timeout_secs: 0,
                },
            });
        }

        let disconnected = sess.is_disconnected();
        let disconnect_reason = if disconnected {
            sess.disconnect_reason().map(|r| AndroidDisconnectReason {
                code: r.code,
                detail: r.detail,
                allow_reconnect: r.allow_reconnect,
            })
        } else {
            None
        };

        AndroidControlPollSnapshot {
            telemetry,
            permissions,
            control_state,
            privacy_black_screen,
            displays,
            active_virtual_display_id,
            remote_clipboard_text,
            chats,
            annotations,
            file_browser_responses,
            file_transfer_events,
            handoff_events,
            disconnected,
            disconnect_reason,
        }
    }

    /// Activate the playback reference on open and discard incomplete near-end
    /// frames before a mute or route change. Serialized with push_mic_pcm.
    pub fn set_voice_tx_active(&self, active: bool) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.set_voice_tx_active(active);
        }
    }

    pub fn push_mic_pcm(&self, mono_48k_f32_le: Vec<u8>) {
        if mono_48k_f32_le.len() < 4 {
            return;
        }
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            if !sess.is_voice_tx_active() {
                return;
            }
            let count = mono_48k_f32_le.len() / 4;
            if count <= 960 {
                let mut stack_buf = [0.0f32; 960];
                for (i, chunk) in mono_48k_f32_le.as_chunks::<4>().0.iter().enumerate() {
                    stack_buf[i] = f32::from_le_bytes(*chunk);
                }
                sess.push_mic_pcm_48k_mono(&stack_buf[..count]);
            } else {
                let mut heap_buf = Vec::with_capacity(count);
                for chunk in mono_48k_f32_le.as_chunks::<4>().0 {
                    heap_buf.push(f32::from_le_bytes(*chunk));
                }
                sess.push_mic_pcm_48k_mono(&heap_buf);
            }
        }
    }

    pub fn set_aec_enabled(&self, enabled: bool) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.set_aec_enabled(enabled);
        }
    }

    pub fn set_aec_delay_ms(&self, delay_ms: i32) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.set_aec_delay_ms(delay_ms);
        }
    }

    pub fn send_relative_mouse(&self, dx: i16, dy: i16) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.send_relative_mouse(dx, dy);
        }
    }

    pub fn send_absolute_mouse(&self, norm_x: f32, norm_y: f32, display_id: u8) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.send_absolute_mouse(norm_x, norm_y, display_id);
        }
    }

    pub fn send_mouse_button(&self, button: u8, pressed: bool) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.send_discrete(DiscreteEventKind::MouseButton { button, pressed });
        }
    }

    pub fn send_scroll(&self, dx: i16, dy: i16) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.send_scroll(dx, dy);
        }
    }

    pub fn send_key(&self, hid_usage: u16, pressed: bool) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.send_discrete(DiscreteEventKind::Key { hid_usage, pressed });
        }
    }

    pub fn attach_gamepad(&self, slot: u8) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.attach_gamepad(slot, GamepadKind::Xbox360);
        }
    }

    pub fn detach_gamepad(&self, slot: u8) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.detach_gamepad(slot);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn send_gamepad_state(
        &self,
        slot: u8,
        buttons: u32,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
        lt: u16,
        rt: u16,
    ) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.send_gamepad_buttons(slot, buttons);
            sess.send_gamepad_analog(slot, lx, ly, rx, ry, lt, rt);
        }
    }

    pub fn send_clipboard_text(&self, text: String) {
        let bytes = text.into_bytes();
        if bytes.is_empty() || bytes.len() > 2 * 1024 * 1024 {
            return;
        }
        let hash = sha256_bytes(&bytes);
        let now = Instant::now();
        {
            let mut last = self.last_clipboard_hash.lock().unwrap();
            if let Some((prev_hash, ts)) = *last
                && prev_hash == hash
                && now.duration_since(ts) < Duration::from_secs(2)
            {
                return;
            }
            *last = Some((hash, now));
        }
        let byte_len = bytes.len() as u64;
        *self.local_clipboard_utf8.lock().unwrap() = bytes;
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.offer_local_clipboard(
                hash,
                vec![ClipboardFormatMeta {
                    mime_type: "text/plain;charset=utf-8".to_owned(),
                    byte_len,
                }],
            );
        }
    }

    /// Pop the next UTF-8 clipboard payload pulled lazily from the Host.
    pub fn poll_remote_clipboard_text(&self) -> Option<String> {
        self.remote_clipboard_queue.lock().unwrap().pop_front()
    }

    pub fn send_asr_text(&self, text: String) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.send_asr_text(text, true);
        }
    }

    pub fn request_idr(&self, reason: String) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.request_idr(reason);
        }
    }

    pub fn telemetry_snapshot(&self) -> Option<AndroidTelemetrySnapshot> {
        let sess = self.session.lock().unwrap().clone()?;
        let mut tel = sess.telemetry.write().unwrap();
        let r = tel.throttled_readout(Instant::now());
        let link_label = match tel.link_kind {
            LinkProfileKind::LanDirect => "LAN Direct",
            LinkProfileKind::TailscaleP2p => "Tailscale P2P",
            LinkProfileKind::RelayP2p => "Relay P2P",
            LinkProfileKind::TailscaleDerp => "Tailscale DERP",
            LinkProfileKind::RelayTunnel => "Relay Tunnel",
        }
        .to_owned();
        Some(AndroidTelemetrySnapshot {
            link_label,
            rtt_ms: r.waterfall.network_rtt_ms,
            fps: r.fps,
            bitrate_mbps: r.bitrate_mbps,
            packet_loss_pct: r.packet_loss_percent,
            fec_recovered: r.fec_recovered_shards,
            max_udp_payload_bytes: tel.max_udp_payload_bytes.min(usize::from(u16::MAX)) as u16,
            aec_backend: sess.aec_backend_name().to_owned(),
        })
    }

    pub fn disconnect_reason(&self) -> Option<AndroidDisconnectReason> {
        let sess = self.session.lock().unwrap().clone()?;
        sess.disconnect_reason().map(|r| AndroidDisconnectReason {
            code: r.code,
            detail: r.detail,
            allow_reconnect: r.allow_reconnect,
        })
    }

    pub fn control_state(&self) -> AndroidControlState {
        let Some(sess) = self.session.lock().unwrap().clone() else {
            return AndroidControlState {
                controller_session_id: 0,
                controller_name: String::new(),
                is_controller: true,
                connected_clients: 0,
                observer_count: 0,
                handoff_available: false,
                pending_handoff_request_id: 0,
                pending_requester_name: String::new(),
            };
        };
        let st = sess.control_state();
        AndroidControlState {
            controller_session_id: st.controller_session_id,
            controller_name: st.controller_name,
            is_controller: st.your_role == ClientControlRole::Controller,
            connected_clients: st.connected_clients,
            observer_count: st.observer_count,
            handoff_available: st.handoff_available,
            pending_handoff_request_id: st.pending_handoff_request_id,
            pending_requester_name: st.pending_requester_name,
        }
    }

    pub fn poll_control_handoff_event(&self) -> Option<AndroidControlHandoffEvent> {
        let sess = self.session.lock().unwrap().clone()?;
        match sess.control_handoff_rx.try_recv().ok()? {
            ClientControlHandoffEvent::IncomingRequest {
                request_id,
                requester_name,
                reason,
                timeout_secs,
                ..
            } => Some(AndroidControlHandoffEvent {
                kind: "incoming_request".to_owned(),
                request_id,
                requester_name,
                approved: false,
                new_controller_name: String::new(),
                reason,
                timeout_secs,
            }),
            ClientControlHandoffEvent::Result {
                request_id,
                approved,
                new_controller_name,
                reason,
                ..
            } => Some(AndroidControlHandoffEvent {
                kind: "result".to_owned(),
                request_id,
                requester_name: String::new(),
                approved,
                new_controller_name,
                reason,
                timeout_secs: 0,
            }),
        }
    }

    pub fn request_control_handoff(&self, reason: String) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.request_control_handoff(reason);
        }
    }

    pub fn respond_control_handoff(&self, request_id: u64, approve: bool, reason: String) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.respond_control_handoff(request_id, approve, reason);
        }
    }

    pub fn release_control(&self, reason: String) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.release_control(reason);
        }
    }

    pub fn check_app_update(
        &self,
        current_version: String,
        include_prerelease: bool,
    ) -> AndroidAppUpdateResult {
        let ver = if current_version.trim().is_empty() {
            env!("CARGO_PKG_VERSION").to_owned()
        } else {
            current_version
        };
        let res = self.rt.block_on(prismlink_net::check_github_app_update(
            &ver,
            "android",
            include_prerelease,
        ));
        let asset = res.recommended_asset;
        AndroidAppUpdateResult {
            current_version: res.current_version,
            latest_version: res.latest_version.unwrap_or_default(),
            has_update: res.has_update,
            status: res.status,
            message: res.message.unwrap_or_default(),
            release_name: res.release_name.unwrap_or_default(),
            release_notes: res.release_notes.unwrap_or_default(),
            release_url: res.release_url.unwrap_or_default(),
            asset_name: asset.as_ref().map(|a| a.name.clone()).unwrap_or_default(),
            asset_url: asset
                .as_ref()
                .map(|a| a.download_url.clone())
                .unwrap_or_default(),
            asset_size: asset.as_ref().map(|a| a.size).unwrap_or(0),
            asset_sha256: asset.and_then(|a| a.sha256).unwrap_or_default(),
            checked_at: res.checked_at,
        }
    }

    pub fn disconnect(&self) {
        let mut dial = self.dial.lock().unwrap();
        dial.invalidate();
        self.stop_session();
    }
}

#[cfg(test)]
mod tests {
    mod reconnect;
    use super::*;
    use prismlink_host_core::{
        HostConfig, HostError, HostServer, InputInjector, TestPatternPipelineFactory,
    };
    use prismlink_media_common::MouseButton;

    struct NoopInput;
    impl InputInjector for NoopInput {
        fn move_mouse_relative(&self, _dx: f32, _dy: f32) -> Result<(), HostError> {
            Ok(())
        }
        fn move_mouse_absolute(
            &self,
            _nx: f32,
            _ny: f32,
            _display_id: u32,
        ) -> Result<(), HostError> {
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

    #[test]
    fn android_ffi_persists_identity_0600_validates_expected_host_id_and_caches_clipboard() {
        let dir = std::env::temp_dir().join(format!(
            "prismlink-android-ffi-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let c1 = PrismLinkAndroidClient::new_with_storage_dir(dir.to_string_lossy().into_owned());
        let fp1 = c1.client_fingerprint();
        let key_path = dir.join("client_identity.key");
        assert!(key_path.is_file());
        for file in ["device_identity.key", "host_identity.key"] {
            assert_eq!(
                std::fs::read(&key_path).unwrap(),
                std::fs::read(dir.join(file)).unwrap()
            );
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "Android identity key must be chmod 0600");
        }

        let c2 = PrismLinkAndroidClient::new_with_storage_dir(dir.to_string_lossy().into_owned());
        assert_eq!(c2.client_fingerprint(), fp1);

        let err = c2
            .connect_lan(
                "127.0.0.1:48989".into(),
                48990,
                None,
                Some("not-a-valid-node-id".into()),
                None,
                "h264".into(),
                1280,
                720,
                60,
            )
            .unwrap_err();
        assert!(matches!(err, PrismLinkFfiError::InvalidAddress { .. }));

        c2.send_clipboard_text("Hello Android Clipboard".into());
        assert_eq!(
            *c2.local_clipboard_utf8.lock().unwrap(),
            b"Hello Android Clipboard".to_vec()
        );
        assert_eq!(
            parse_mac_address("AA:BB:CC:DD:EE:FF"),
            Some([0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF])
        );
        assert!(parse_mac_address("invalid").is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn android_ffi_live_host_session_chat_files_displays_and_whitespace_password() {
        let dir = std::env::temp_dir().join(format!(
            "prismlink-android-ffi-live-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let browse_root = dir.join("shared");
        std::fs::create_dir_all(&browse_root).unwrap();
        std::fs::write(browse_root.join("readme.txt"), b"android-ffi-ok").unwrap();

        let client =
            PrismLinkAndroidClient::new_with_storage_dir(dir.to_string_lossy().into_owned());

        let cfg = HostConfig {
            host_name: "FFI-Live-Host".into(),
            bind_ip: "127.0.0.1".parse().unwrap(),
            tcp_port: 0,
            udp_port: 0,
            enable_mdns: false,
            enable_webrtc_gateway: false,
            enable_admin_http: false,
            issue_pin_on_start: false,
            require_pin_always: true,
            test_pattern: true,
            data_dir: dir.join("host_data"),
            ..HostConfig::default()
        };

        let running = client.rt.block_on(async {
            let running = HostServer::new(
                cfg,
                proto::PlatformOs::Linux,
                Arc::new(TestPatternPipelineFactory::new(640, 360, 30)),
                Arc::new(NoopInput),
            )
            .expect("construct test HostServer")
            .start()
            .await
            .expect("start test HostServer");
            let admin = running.admin_handle();
            // Set an unattended password containing leading/trailing spaces to verify NO `.trim()` bug!
            let _ = admin
                .update_settings(prismlink_host_core::AdminSettingsPatch {
                    file_browser_enabled: Some(true),
                    file_browser_root: Some(Some(browse_root.to_string_lossy().into_owned())),
                    file_save_dir: Some(browse_root.to_string_lossy().into_owned()),
                    ..Default::default()
                })
                .await;
            let _ = admin
                .set_unattended_password(Some("  pass with spaces  ".to_owned()))
                .await;
            running
        });
        let host_node_id = running.host_id;
        let tcp_addr = running.tcp_addr;
        let udp_addr = running.udp_addr;

        let codec = client
            .connect_candidates(
                vec![tcp_addr.to_string()],
                udp_addr.port(),
                None,
                Some(host_node_id.to_string()),
                Some("  pass with spaces  ".to_owned()),
                None,
                None,
                "h264".into(),
                1280,
                720,
                60,
            )
            .expect("FFI connect_candidates with whitespace password must succeed");
        assert!(!codec.is_empty());
        assert!(!client.is_disconnected());
        assert_eq!(
            client.connected_host_id().as_deref(),
            Some(host_node_id.to_string().as_str())
        );

        // H-3: Verify pinned_hosts.txt is persisted on disk with 0600 permissions and reloaded across restarts
        let pins_file = dir.join("pinned_hosts.txt");
        assert!(
            pins_file.is_file(),
            "pinned_hosts.txt must be persisted on successful connect"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&pins_file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "pinned_hosts.txt must be chmod 0600");
        }
        let reloaded = load_pinned_hosts_from_dir(&dir);
        assert_eq!(reloaded.get(&tcp_addr), Some(&host_node_id));

        let displays = client.displays();
        assert!(!displays.is_empty(), "expected at least 1 host display");
        let config_updates = {
            let guard = client.session.lock().unwrap();
            guard.as_ref().unwrap().active_stream_config_rx.clone()
        };
        // The initial host config can arrive after switch_display's optimistic
        // local write. Require a host round trip for each switch, including back.
        for display_id in [7, displays[0].display_id] {
            client.switch_display(display_id);
            let deadline = Instant::now() + Duration::from_secs(3);
            loop {
                let config = config_updates
                    .recv_deadline(deadline)
                    .unwrap_or_else(|e| panic!("host did not confirm display {display_id}: {e}"));
                if config.display_id == display_id {
                    break;
                }
            }
            let guard = client.session.lock().unwrap();
            let active = guard.as_ref().expect("connected session");
            assert_eq!(
                active.active_video_config.read().unwrap().display_id,
                display_id
            );
        }
        // Raw LE f32 audio uplink helper handles valid and unaligned frames cleanly
        // A partially filled 10 ms AEC frame must not cross mute or route changes.
        let audio_session = client.session.lock().unwrap().clone().unwrap();
        let partial = 0.25f32.to_le_bytes().repeat(192);
        assert!(!audio_session.is_voice_tx_active());
        client.set_voice_tx_active(true);
        assert!(audio_session.is_voice_tx_active());
        client.push_mic_pcm(partial.clone());
        client.push_mic_pcm(vec![1u8, 2u8]);
        client.set_voice_tx_active(false);
        assert!(!audio_session.is_voice_tx_active());
        client.push_mic_pcm(partial);
        client.set_voice_tx_active(true);
        assert!(
            audio_session
                .process_mic_dsp_48k_mono(&[0.1; 288])
                .is_empty()
        );
        assert_eq!(audio_session.process_mic_dsp_48k_mono(&[0.1; 192]).len(), 1);
        client.set_voice_tx_active(false);
        drop(audio_session);

        let perms = client.session_permissions();
        assert!(perms.allow_keyboard_mouse && !perms.view_only);

        // Chat + Annotation + File Browser list roundtrip
        let sent = client.send_chat("hello from android ffi".into()).unwrap();
        assert_eq!(sent.text, "hello from android ffi");
        client.send_annotation(AndroidAnnotationEvent {
            stroke_id: 1,
            action: "laser".into(),
            display_id: 0,
            color_argb: 0xffff3b30,
            stroke_width: 4.0,
            points: vec![AndroidAnnotationPoint { x: 0.25, y: 0.5 }],
            from_host: false,
        });

        let req_id = client.file_browser_list(String::new());
        assert!(req_id > 0);
        let mut got_list = None;
        for _ in 0..40 {
            if let Some(resp) = client.poll_file_browser_response() {
                got_list = Some(resp);
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        let resp = got_list.expect("expected file_browser_list response");
        assert!(resp.ok, "file_browser_list failed: {}", resp.error);
        assert!(resp.entries.iter().any(|e| e.name == "readme.txt"));

        // Even a failed browser request used to auto-accept unrelated pushes for a minute.
        assert!(client.file_browser_download("missing.txt".into()) > 0);
        client
            .rt
            .block_on(
                running
                    .admin_handle()
                    .send_file_to_active_session(browse_root.join("readme.txt"), None),
            )
            .unwrap();
        let next_event = || {
            for _ in 0..120 {
                if let Some(event) = client.poll_file_transfer_event() {
                    return event;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            panic!("missing Android transfer event")
        };
        let unsolicited = next_event();
        assert_eq!(unsolicited.status, "pending");
        client.respond_incoming_file_offer(unsolicited.transfer_id, false);
        assert_eq!(next_event().status, "failed");

        assert!(client.file_browser_download("readme.txt".into()) > 0);
        let offer = next_event();
        assert_eq!(offer.status, "pending");
        client.respond_incoming_file_offer(offer.transfer_id, true);
        let mut completed_download_path: Option<String> = None;
        for _ in 0..6 {
            let ev = next_event();
            assert_eq!(ev.transfer_id, offer.transfer_id);
            if ev.status == "completed" && ev.direction == "download" {
                completed_download_path = Some(ev.detail);
                break;
            }
        }
        let saved = completed_download_path
            .expect("Android file_browser_download must complete without 15s PendingOffer timeout");
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "android-ffi-ok");

        // M2: FFI parity methods (apps, reconfigure_stream, set_host_audio_mute) must run cleanly
        let _apps = client.apps();
        client.reconfigure_stream(1280, 720, 60, 12_000);
        client.set_host_audio_mute(true);

        client.disconnect();
        assert!(client.is_disconnected());
        assert!(client.poll_video_frame(2).is_none());
        assert!(client.poll_audio_pcm().is_none());

        // M2: connect_with_config honors explicit codec (prefer_auto_codec = false) & extended options
        let codec2 = client
            .connect_with_config(AndroidConnectConfig {
                candidate_tcp_addrs: vec![tcp_addr.to_string()],
                udp_port: udp_addr.port(),
                pin: None,
                expected_host_id: Some(host_node_id.to_string()),
                unattended_password: Some("  pass with spaces  ".to_owned()),
                relay_server: None,
                relay_key: None,
                codec: "h264".into(),
                width: 1280,
                height: 720,
                fps: 60,
                bitrate_kbps: 15_000,
                chroma_444: false,
                hdr10: false,
                mute_host_speakers: false,
                request_auto_unlock: false,
                audio_layout: "2.0".into(),
            })
            .expect("connect_with_config must succeed");
        assert_eq!(codec2, "h264");
        client.disconnect();

        client.rt.block_on(running.shutdown());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn audio_frame_le_bytes_encode_decode_roundtrip() {
        let samples = [-1.0f32, -0.25, 0.0, 0.5, 0.996_093_75];
        let mut encoded = Vec::with_capacity(samples.len() * 4);
        for s in samples {
            encoded.extend_from_slice(&s.to_le_bytes());
        }
        let frame = AndroidAudioFrame {
            sample_rate_hz: 48_000,
            channels: 2,
            pcm_f32_le: encoded,
        };
        assert_eq!(frame.pcm_f32_le.len(), samples.len() * 4);
        let decoded: Vec<f32> = frame
            .pcm_f32_le
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes(*c))
            .collect();
        assert_eq!(decoded, samples);
    }
}
