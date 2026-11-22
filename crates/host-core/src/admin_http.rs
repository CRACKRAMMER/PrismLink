use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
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
use tokio::sync::{mpsc, oneshot, watch};
use tracing::{info, warn};

use crate::audit::{AuditLogEntry, AuditLogStore};
use crate::host_settings::{
    AdminSessionStateFile, HostAppConfig, PersistedHostSettings, default_audit_log_path,
};
use crate::pairing::{AuthorizedClient, PairingManager, PinStatusSnapshot};
use crate::power::sync_host_autostart;
use crate::traits::{
    AudioBackend, ClipboardBackend, CreatedVirtualDisplay, InputInjector, PlatformHealthItem,
    VideoPipelineFactory, VirtualCameraBackend, VirtualCameraStatus, VirtualDisplayBackend,
    VirtualDisplaySpec, VirtualMicStatus,
};
use crate::webrtc_str0m::{RunningWebRtcGateway, Str0mWebRtcGateway, load_embedded_asset};
use crate::{HostError, WebRtcGatewayHook};

pub const BOOTSTRAP_TOKEN_TTL: Duration = Duration::from_secs(30);

/// Metadata tracked for each live connected client session (native UDP/TLS or WebRTC).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveSessionInfo {
    pub session_id: String,
    pub client_name: String,
    pub peer_addr: String,
    pub link_profile: String,
    pub transport: String,
    pub connected_since_unix: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct ActiveNativeSessionEntry {
    pub info: ActiveSessionInfo,
    pub kick_tx: watch::Sender<bool>,
    pub file_send_tx: mpsc::UnboundedSender<PathBuf>,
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
    pub require_pin_always: Option<bool>,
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
    pub privacy_black_screen: Option<bool>,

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

    pub global_prep_cmd: Option<Option<String>>,
    pub global_undo_cmd: Option<Option<String>>,
    pub apps: Option<Vec<HostAppConfig>>,
}

/// Dynamic hook that lets `HostAdminHandle` swap live WebRTC gateway state inside `HostServer`.
pub(crate) struct DynamicWebRtcSlot {
    pub gateway: Option<Arc<Str0mWebRtcGateway>>,
    pub running: Option<RunningWebRtcGateway>,
}

/// Shared control plane used by `admin_http.rs`, native System Tray, and `RunningHostServer`.
pub struct HostAdminState {
    pub host_id: NodeId,
    pub platform_os: &'static str,
    pub tcp_port: RwLock<u16>,
    pub udp_port: RwLock<u16>,
    pub bind_ip: RwLock<IpAddr>,
    pub admin_port: RwLock<u16>,
    pub authorized_clients_path: PathBuf,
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
    pub active_virtual_display: Mutex<Option<CreatedVirtualDisplay>>,
    pub health_checks: Vec<PlatformHealthItem>,
    pub audit_log: Arc<AuditLogStore>,
    pub(crate) active_sessions: RwLock<HashMap<u64, ActiveNativeSessionEntry>>,
    pub(crate) webrtc_slot: tokio::sync::Mutex<DynamicWebRtcSlot>,
    pub dynamic_webrtc_hook: Arc<DynamicWebRtcProxy>,
    pub(crate) rebind_net_tx: RwLock<Option<mpsc::UnboundedSender<NetworkRebindRequest>>>,
    pub(crate) admin_server_slot: tokio::sync::Mutex<Option<RunningAdminServer>>,
    pub tailscale_api: TailscaleLocalApi,
    pub shutdown_tx: watch::Sender<bool>,
    bearer_token: String,
    cookie_token: String,
    bootstrap_tokens: Mutex<HashMap<String, Instant>>,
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
    pub fn issue_bootstrap_token(&self) -> String {
        let tok = random_hex_32();
        let now = Instant::now();
        let mut guard = self.state.bootstrap_tokens.lock().unwrap();
        guard.retain(|_, exp| *exp > now);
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
        let _ = self.state.shutdown_tx.send(true);
    }

    pub fn active_sessions(&self) -> Vec<ActiveSessionInfo> {
        self.state
            .active_sessions
            .read()
            .unwrap()
            .values()
            .map(|e| e.info.clone())
            .collect()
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
        let count = entries.len();
        for tx in entries {
            let _ = tx.send(true);
        }
        count
    }

    pub fn list_devices(&self) -> Vec<AuthorizedClient> {
        self.state
            .pairing
            .lock()
            .unwrap()
            .trust_store()
            .list()
            .into_iter()
            .cloned()
            .collect()
    }

    pub fn revoke_device(&self, client_id_str: &str) -> Result<bool, HostError> {
        let node_id: NodeId = client_id_str
            .parse()
            .map_err(|e| HostError::Config(format!("invalid client_id: {e}")))?;
        let mut mgr = self.state.pairing.lock().unwrap();
        let removed = mgr.revoke_client(&node_id).is_some();
        if removed {
            mgr.trust_store()
                .save_to_path(&self.state.authorized_clients_path)?;
        }
        Ok(removed)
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
        if let Ok(ts) = self.state.tailscale_api.status().await {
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
        let ts_status: Option<TailscaleStatus> = self.state.tailscale_api.status().await.ok();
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
            None => (None, "Unavailable".to_owned(), None),
        };

        let prioritized = PairUriPayload::prioritize_addrs(&local_ips);
        let web_url = if web_enabled {
            let primary = prioritized
                .first()
                .copied()
                .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
            let scheme = if web_is_https { "https" } else { "http" };
            Some(format!("{scheme}://{primary}:{web_port}"))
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

        let active_virtual_display_id = self
            .state
            .active_virtual_display
            .lock()
            .unwrap()
            .as_ref()
            .map(|d| d.display.display_id);
        let displays = self
            .state
            .video_factory
            .probe_displays()
            .unwrap_or_default();
        let audio_outputs = self.state.audio.list_output_devices();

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
            settings,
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
        if let Some(lang) = patch.ui_language
            && (lang == "zh-CN" || lang == "en")
        {
            settings.ui_language = lang;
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
        if let Some(req_pin) = patch.require_pin_always {
            settings.require_pin_always = req_pin;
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
        if let Some(v) = patch.fec_mode
            && matches!(v.as_str(), "auto" | "manual")
        {
            settings.fec_mode = v;
        }
        if let Some(v) = patch.fec_min_parity_percent {
            settings.fec_min_parity_percent = v.clamp(0, 50);
        }
        if let Some(v) = patch.link_profile_override
            && matches!(
                v.as_str(),
                "auto" | "lan" | "tailscale_p2p" | "tailscale_derp"
            )
        {
            settings.link_profile_override = v;
        }
        if let Some(mtu) = patch.mtu_override {
            settings.mtu_override = mtu.map(|m| m.clamp(1000, 1460));
        }
        if let Some(wb) = patch.wayland_backend
            && matches!(wb.as_str(), "auto" | "kde" | "gnome" | "portal")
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
        if let Some(v) = patch.privacy_black_screen {
            settings.privacy_black_screen = v;
        }
        if let Some(dev) = patch.preferred_audio_device {
            settings.preferred_audio_device = dev.filter(|s| !s.trim().is_empty());
        }
        if let Some(v) = patch.mute_host_on_connect {
            settings.mute_host_on_connect = v;
        }
        if let Some(v) = patch.virtual_mic_enabled {
            settings.virtual_mic_enabled = v;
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
        if let Some(v) = patch.gamepad_emulation
            && matches!(v.as_str(), "xbox360" | "dualsense")
        {
            settings.gamepad_emulation = v;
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

        // Live toggle Virtual Display if requested
        if let Some(want_vd) = patch.virtual_display_active {
            self.set_virtual_display_active(want_vd, &settings)?;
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
            sync_host_autostart(settings.autostart_enabled, settings.start_minimized_tray);
        }

        *self.state.settings.write().unwrap() = settings.clone();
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
        let imported = PersistedHostSettings::import_json(raw)?;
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
            require_pin_always: Some(imported.require_pin_always),
            enable_webrtc_gateway: Some(imported.enable_webrtc_gateway),
            web_tls_cert: Some(imported.web_tls_cert),
            web_tls_key: Some(imported.web_tls_key),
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
            privacy_black_screen: Some(imported.privacy_black_screen),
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
            global_prep_cmd: Some(imported.global_prep_cmd),
            global_undo_cmd: Some(imported.global_undo_cmd),
            apps: Some(imported.apps),
            virtual_display_active: None,
        };
        self.update_settings(patch).await
    }

    pub async fn reset_settings_default(&self) -> Result<AdminOverviewResponse, HostError> {
        let def = PersistedHostSettings::default();
        let json = def.export_json()?;
        self.import_settings_json(&json).await
    }

    /// Initiate a rate-limited `Host -> Client` file push over `ChannelId::FileTransfer`.
    pub fn send_file_to_active_session(
        &self,
        path: PathBuf,
        session_id: Option<&str>,
    ) -> Result<(String, String), HostError> {
        if !path.is_file() {
            return Err(HostError::Config(format!(
                "file not found: {}",
                path.display()
            )));
        }
        let digest = sha256_file(&path)?;
        let hex_sha: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        let sessions = self.state.active_sessions.read().unwrap();
        let entry = if let Some(sid_str) = session_id {
            let sid = sid_str
                .parse::<u64>()
                .map_err(|_| HostError::Config("invalid session_id".into()))?;
            sessions.get(&sid)
        } else {
            sessions.values().next()
        };
        let Some(entry) = entry else {
            return Err(HostError::Config(
                "no active connected client session to receive file".into(),
            ));
        };
        let target_sid = entry.info.session_id.clone();
        entry
            .file_send_tx
            .send(path)
            .map_err(|_| HostError::Config("session file channel closed".into()))?;
        Ok((target_sid, hex_sha))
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
        let gw = Str0mWebRtcGateway::new(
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
        .with_virtual_camera(self.state.virtual_camera.clone());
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

    let task = tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((stream, peer_addr)) => {
                    if !peer_addr.ip().is_loopback() {
                        continue;
                    }
                    let h = handle.clone();
                    let bound_port = local_addr.port();
                    tokio::spawn(async move {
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
    let mut raw = Vec::with_capacity(4096);
    let mut chunk = [0u8; 2048];
    let header_end = loop {
        let Ok(n) = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk))
            .await
            .unwrap_or(Ok(0))
        else {
            return;
        };
        if n == 0 {
            return;
        }
        raw.extend_from_slice(&chunk[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if raw.len() > 32 * 1024 {
            let _ = write_response(&mut stream, 431, "text/plain", b"Headers Too Large", &[]).await;
            return;
        }
    };

    let head_str = String::from_utf8_lossy(&raw[..header_end]);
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
            if key == "content-length" {
                content_length = val.parse().unwrap_or(0);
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
    while raw.len() < body_start + content_length {
        let Ok(n) = tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk))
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
    let body = &raw[body_start..raw.len().min(body_start + content_length)];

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
                let _ = write_response(&mut stream, 302, "text/plain", b"", &[&location, &cookie])
                    .await;
                return;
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
            let _ =
                write_response(&mut stream, 302, "text/plain", b"", &["Location: /admin"]).await;
            return;
        }
        if let Some((asset, mime)) = load_embedded_asset("index.html") {
            let _ = write_response(&mut stream, 200, mime, &asset, &[]).await;
        } else {
            let _ = write_response(&mut stream, 404, "text/plain", b"Not Found", &[]).await;
        }
        return;
    }

    if method == "GET" && !path.starts_with("/admin/api/") {
        if let Some((asset, mime)) = load_embedded_asset(path) {
            let _ = write_response(&mut stream, 200, mime, &asset, &[]).await;
            return;
        }
        let _ = write_response(&mut stream, 404, "text/plain", b"Not Found", &[]).await;
        return;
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
    match (method.as_str(), path) {
        ("GET", "/admin/api/overview") => {
            let overview = handle.overview().await;
            let json = serde_json::to_vec(&overview).unwrap_or_default();
            let _ = write_response(&mut stream, 200, "application/json", &json, &[]).await;
        }
        ("GET", "/admin/api/pin") => {
            let status = handle.pin_status().await;
            let json = serde_json::to_vec(&status).unwrap_or_default();
            let _ = write_response(&mut stream, 200, "application/json", &json, &[]).await;
        }
        ("POST", "/admin/api/pin") => {
            let status = handle.issue_pin().await;
            let json = serde_json::to_vec(&status).unwrap_or_default();
            let _ = write_response(&mut stream, 200, "application/json", &json, &[]).await;
        }
        ("GET", "/admin/api/devices") => {
            let devices = handle.list_devices();
            let json = serde_json::to_vec(&devices).unwrap_or_default();
            let _ = write_response(&mut stream, 200, "application/json", &json, &[]).await;
        }
        ("DELETE", p) if p.starts_with("/admin/api/devices/") => {
            let id = p.trim_start_matches("/admin/api/devices/");
            match handle.revoke_device(id) {
                Ok(removed) => {
                    let json = serde_json::json!({ "removed": removed }).to_string();
                    let _ =
                        write_response(&mut stream, 200, "application/json", json.as_bytes(), &[])
                            .await;
                }
                Err(e) => {
                    let json = serde_json::json!({ "error": e.to_string() }).to_string();
                    let _ =
                        write_response(&mut stream, 400, "application/json", json.as_bytes(), &[])
                            .await;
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
            let json = serde_json::json!({ "disconnected": disconnected }).to_string();
            let _ =
                write_response(&mut stream, 200, "application/json", json.as_bytes(), &[]).await;
        }
        ("GET", "/admin/api/health") => {
            let report = handle.health_report().await;
            let json = serde_json::to_vec(&report).unwrap_or_default();
            let _ = write_response(&mut stream, 200, "application/json", &json, &[]).await;
        }
        ("GET", "/admin/api/audit") => {
            let logs = handle.list_audit_log(100);
            let json = serde_json::to_vec(&logs).unwrap_or_default();
            let _ = write_response(&mut stream, 200, "application/json", &json, &[]).await;
        }
        ("GET", "/admin/api/displays") => {
            let displays = handle
                .state
                .video_factory
                .probe_displays()
                .unwrap_or_default();
            let json = serde_json::to_vec(&displays).unwrap_or_default();
            let _ = write_response(&mut stream, 200, "application/json", &json, &[]).await;
        }
        ("GET", "/admin/api/audio-devices") => {
            let json = serde_json::json!({
                "outputs": handle.state.audio.list_output_devices(),
                "inputs": handle.state.audio.list_input_devices(),
            })
            .to_string();
            let _ =
                write_response(&mut stream, 200, "application/json", json.as_bytes(), &[]).await;
        }
        ("GET", "/admin/api/config/export") => match handle.export_settings_json() {
            Ok(json) => {
                let _ = write_response(&mut stream, 200, "application/json", json.as_bytes(), &[])
                    .await;
            }
            Err(e) => {
                let json = serde_json::json!({ "error": e.to_string() }).to_string();
                let _ = write_response(&mut stream, 500, "application/json", json.as_bytes(), &[])
                    .await;
            }
        },
        ("POST", "/admin/api/config/import") => {
            let raw_str = String::from_utf8_lossy(body);
            match handle.import_settings_json(&raw_str).await {
                Ok(ov) => {
                    let json = serde_json::to_vec(&ov).unwrap_or_default();
                    let _ = write_response(&mut stream, 200, "application/json", &json, &[]).await;
                }
                Err(e) => {
                    let status = if e.to_string().contains("port") {
                        409
                    } else {
                        400
                    };
                    let json = serde_json::json!({ "error": e.to_string() }).to_string();
                    let _ = write_response(
                        &mut stream,
                        status,
                        "application/json",
                        json.as_bytes(),
                        &[],
                    )
                    .await;
                }
            }
        }
        ("POST", "/admin/api/config/reset") => match handle.reset_settings_default().await {
            Ok(ov) => {
                let json = serde_json::to_vec(&ov).unwrap_or_default();
                let _ = write_response(&mut stream, 200, "application/json", &json, &[]).await;
            }
            Err(e) => {
                let json = serde_json::json!({ "error": e.to_string() }).to_string();
                let _ = write_response(&mut stream, 409, "application/json", json.as_bytes(), &[])
                    .await;
            }
        },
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
                Some(path) => match handle.send_file_to_active_session(path, session_opt) {
                    Ok((sid, sha256)) => {
                        let json = serde_json::json!({
                            "transfer_started": true,
                            "session_id": sid,
                            "sha256": sha256,
                        })
                        .to_string();
                        let _ = write_response(
                            &mut stream,
                            200,
                            "application/json",
                            json.as_bytes(),
                            &[],
                        )
                        .await;
                    }
                    Err(e) => {
                        let json = serde_json::json!({ "error": e.to_string() }).to_string();
                        let _ = write_response(
                            &mut stream,
                            400,
                            "application/json",
                            json.as_bytes(),
                            &[],
                        )
                        .await;
                    }
                },
                None => {
                    let _ = write_response(
                        &mut stream,
                        400,
                        "application/json",
                        br#"{"error":"missing path"}"#,
                        &[],
                    )
                    .await;
                }
            }
        }
        ("PATCH", "/admin/api/settings") => {
            match serde_json::from_slice::<AdminSettingsPatch>(body) {
                Ok(patch) => match handle.update_settings_with_rebind(patch).await {
                    Ok((overview, pending_admin)) => {
                        let json = serde_json::to_vec(&overview).unwrap_or_default();
                        let _ =
                            write_response(&mut stream, 200, "application/json", &json, &[]).await;
                        // Guardrail #1: Flush and half-close socket cleanly BEFORE rebinding 127.0.0.1:<admin_port>
                        let _ = stream.shutdown().await;
                        if let Some(pending) = pending_admin {
                            let h = handle.clone();
                            tokio::spawn(async move {
                                h.execute_pending_admin_rebind(pending).await;
                            });
                        }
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
                        let _ = write_response(
                            &mut stream,
                            status,
                            "application/json",
                            json.as_bytes(),
                            &[],
                        )
                        .await;
                    }
                },
                Err(e) => {
                    let json = serde_json::json!({ "error": format!("bad_json: {e}") }).to_string();
                    let _ =
                        write_response(&mut stream, 400, "application/json", json.as_bytes(), &[])
                            .await;
                }
            }
        }
        ("POST", "/admin/api/bootstrap") if matches!(auth_kind, ApiAuthKind::Bearer) => {
            let next_sec = serde_json::from_slice::<serde_json::Value>(body)
                .ok()
                .and_then(|v| v.get("next").and_then(|s| s.as_str()).map(str::to_owned));
            let url = handle.build_tray_admin_url(next_sec.as_deref());
            let json = serde_json::json!({ "url": url }).to_string();
            let _ =
                write_response(&mut stream, 200, "application/json", json.as_bytes(), &[]).await;
        }
        ("POST", "/admin/api/shutdown") => {
            let _ = write_response(
                &mut stream,
                200,
                "application/json",
                br#"{"shutting_down":true}"#,
                &[],
            )
            .await;
            handle.request_shutdown();
        }
        _ => {
            let _ = write_response(
                &mut stream,
                404,
                "application/json",
                br#"{"error":"not_found"}"#,
                &[],
            )
            .await;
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
    if auth_kind == ApiAuthKind::Cookie
        && !headers.contains_key("origin")
        && !headers.contains_key("sec-fetch-site")
    {
        return false;
    }
    true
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
                Some("sudo install -Dm644 packaging/linux/org.prismlink.Host.desktop /usr/share/applications/org.prismlink.Host.desktop".into())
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

async fn write_response<S: AsyncWrite + Unpin>(
    stream: &mut S,
    status: u16,
    content_type: &str,
    body: &[u8],
    extra_headers: &[&str],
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
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         X-Frame-Options: DENY\r\n\
         Connection: close\r\n",
        body.len()
    );
    for h in extra_headers {
        head.push_str(h);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await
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
    // `/admin` strictly binds 127.0.0.1 — NEVER `new_bind_ip`!
    probe_tcp(
        "admin_port",
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        new_admin,
        new_admin == old_admin || owned_tcp_ports.contains(&new_admin),
    )?;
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
    let audit_path = settings_path
        .parent()
        .map(|p| p.join("audit_log.jsonl"))
        .unwrap_or_else(default_audit_log_path);
    Arc::new(HostAdminState {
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
        input,
        audio,
        audio_enabled,
        clipboard,
        virtual_display,
        virtual_camera,
        active_virtual_display: Mutex::new(None),
        health_checks,
        audit_log: Arc::new(AuditLogStore::open(audit_path)),
        active_sessions: RwLock::new(HashMap::new()),
        webrtc_slot: tokio::sync::Mutex::new(DynamicWebRtcSlot {
            gateway: initial_webrtc_gw,
            running: initial_webrtc_running,
        }),
        dynamic_webrtc_hook,
        rebind_net_tx: RwLock::new(None),
        admin_server_slot: tokio::sync::Mutex::new(None),
        tailscale_api: TailscaleLocalApi::default(),
        shutdown_tx,
        bearer_token,
        cookie_token,
        bootstrap_tokens: Mutex::new(HashMap::new()),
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
}
