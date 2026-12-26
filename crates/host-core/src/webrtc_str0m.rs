use std::collections::{HashMap, VecDeque};
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant};

use bytes::Bytes;
use prismlink_media_common::{
    AudioCaptureConfig, AudioChannelLayout, AudioPcmFrame, CameraFrameI420, ChromaSubsampling,
    ClipboardFormatMeta, ClipboardOfferMeta, ColorSpace, EncodedPacket, GamepadKind, GamepadState,
    IncomingFileReceiver, MouseButton, OpusAudioDecoder, OpusAudioEncoder, StreamVideoConfig,
    VideoCodec, remix_interleaved_f32, sha256_bytes, sha256_file,
};
use prismlink_net::{RECOMMENDED_UDP_BUF_BYTES, bind_tuned_udp_socket};
use prismlink_protocol::{NodeId, proto};
use serde::{Deserialize, Serialize};
use str0m::change::SdpOffer;
use str0m::format::Codec;
use str0m::media::{Frequency, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::{broadcast, mpsc, watch};
use tracing::{debug, info, warn};

use crate::admin_http::{
    ActiveNativeSessionEntry, ActiveSessionInfo, ChatLogEntry, HostAdminState, unix_now_secs,
};
use crate::{
    ApprovalDecision, AudioBackend, AudioStreamHandle, ClipboardBackend, ClipboardLazyFetcher,
    FileBrowserService, GamepadInjector, HostAdminHandle, HostError, InputInjector,
    MediaThreadHandle, NoopPrivacyModeBackend, NoopVirtualCameraBackend, PairingManager,
    PersistedHostSettings, PrivacyModeBackend, SessionPermissions, VideoPipelineFactory,
    VirtualCameraBackend, WebPinResult, WebRtcGatewayHook, default_host_files_dir,
    execute_remote_power_action, spawn_video_media_thread, verify_unattended_password_hash,
};

const MAX_WEBRTC_PEERS: usize = 4;
const MAX_CONCURRENT_INCOMING_FILES: usize = 4;

static STR0M_CRYPTO_INIT: Once = Once::new();

fn ensure_str0m_crypto() {
    STR0M_CRYPTO_INIT.call_once(|| {
        str0m::crypto::from_feature_flags().install_process_default();
    });
}

#[cfg(prismlink_has_web_dist)]
#[derive(rust_embed::RustEmbed)]
#[folder = "../../apps/web/dist"]
struct EmbeddedWebAssets;

pub(crate) fn load_embedded_asset(path: &str) -> Option<(Vec<u8>, &'static str)> {
    let clean_path = path.split('?').next().unwrap_or(path);
    let trimmed = clean_path.trim_start_matches('/');
    let key = if trimmed.is_empty() {
        "index.html"
    } else {
        trimmed
    };
    #[cfg(prismlink_has_web_dist)]
    {
        let file = EmbeddedWebAssets::get(key)?;
        Some((file.data.into_owned(), content_type_for_path(key)))
    }
    #[cfg(not(prismlink_has_web_dist))]
    {
        if key == "index.html" {
            let html = b"<!doctype html><meta charset=\"utf-8\"><title>PrismLink Web</title>\
<body style=\"background:#09090b;color:#f4f4f5;font-family:system-ui,monospace;padding:2rem\">\
<h1>PrismLink Web Gateway Active</h1>\
<p>Frontend assets were not pre-built into this binary. Run <code>pnpm --filter @prismlink/web build</code> and rebuild <code>prismlink-host</code>.</p>\
</body>";
            Some((html.to_vec(), "text/html; charset=utf-8"))
        } else {
            None
        }
    }
}

fn content_type_for_path(path: &str) -> &'static str {
    if path.ends_with(".html") {
        "text/html; charset=utf-8"
    } else if path.ends_with(".js") || path.ends_with(".mjs") {
        "application/javascript; charset=utf-8"
    } else if path.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if path.ends_with(".svg") {
        "image/svg+xml"
    } else if path.ends_with(".png") {
        "image/png"
    } else if path.ends_with(".json") {
        "application/json; charset=utf-8"
    } else if path.ends_with(".wasm") {
        "application/wasm"
    } else {
        "application/octet-stream"
    }
}

#[derive(Debug, Clone)]
struct BroadcastAudioChunk {
    opus: Bytes,
    timestamp_48k: u32,
}

struct StandaloneMediaGuard {
    video_handle: Option<MediaThreadHandle>,
    video_cfg: StreamVideoConfig,
    video_pump_stop: Arc<AtomicBool>,
    audio_handle: Option<Box<dyn AudioStreamHandle>>,
    audio_pump_stop: Arc<AtomicBool>,
}

impl StandaloneMediaGuard {
    fn stop(mut self) {
        self.video_pump_stop.store(true, Ordering::Release);
        self.audio_pump_stop.store(true, Ordering::Release);
        if let Some(vh) = self.video_handle.take() {
            let _ = vh.stop();
        }
        if let Some(ah) = self.audio_handle.take() {
            ah.stop();
        }
    }
}

struct ActiveWebPeerHandle {
    auth_via: &'static str,
    kick_tx: watch::Sender<bool>,
}

/// Built-in sans-I/O `str0m` WebRTC gateway + embedded Vite UI server.
///
/// Reuses hardware-encoded packets when a native client is active, and seamlessly spins up
/// an on-demand capture/encode loop when browser peers connect standalone.
/// Enforces live `PersistedHostSettings` policies identically to native TCP/UDP sessions (H-1).
pub struct Str0mWebRtcGateway {
    host_name: String,
    platform_os: String,
    video_factory: Arc<dyn VideoPipelineFactory>,
    input: Arc<dyn InputInjector>,
    audio: Option<Arc<dyn AudioBackend>>,
    clipboard: Option<Arc<dyn ClipboardBackend>>,
    gamepad: RwLock<Option<Arc<dyn GamepadInjector>>>,
    privacy: RwLock<Arc<dyn PrivacyModeBackend>>,
    admin_state: RwLock<Option<Weak<HostAdminState>>>,
    virtual_camera: RwLock<Arc<dyn VirtualCameraBackend>>,
    file_save_dir: RwLock<PathBuf>,
    settings_provider: RwLock<Option<Arc<dyn Fn() -> PersistedHostSettings + Send + Sync>>>,
    pairing: Arc<Mutex<PairingManager>>,
    video_tx: broadcast::Sender<EncodedPacket>,
    audio_tx: broadcast::Sender<BroadcastAudioChunk>,
    clipboard_out_tx: broadcast::Sender<String>,
    clipboard_image_out_tx: broadcast::Sender<String>,
    chat_tx: broadcast::Sender<String>,
    annotation_tx: broadcast::Sender<String>,
    active_peers: AtomicUsize,
    next_peer_id: AtomicU64,
    active_peer_handles: Mutex<HashMap<u64, ActiveWebPeerHandle>>,
    peer_shutdown_tx: watch::Sender<u64>,
    native_stream_count: AtomicUsize,
    /// Codec currently emitted by the active native stream (`0 = None, 1 = H264, 2 = Hevc, 3 = Av1`).
    native_video_codec: AtomicU8,
    /// Codec negotiated by WebRTC browser peers (`1 = H264, 3 = Av1`; browsers in str0m never decode HEVC).
    preferred_web_codec: AtomicU8,
    standalone_media_running: AtomicBool,
    standalone_transitioning: AtomicBool,
    idr_requested: AtomicBool,
    last_standalone_pli_at: Mutex<Option<Instant>>,
    standalone_media: Mutex<Option<StandaloneMediaGuard>>,
    fallback_arbiter: OnceLock<Arc<crate::ControlArbiter>>,
    fallback_vmic_mixer: Arc<crate::SharedVirtualMicMixer>,
    argon2_sem: Arc<tokio::sync::Semaphore>,
    self_weak: Weak<Self>,
}

fn video_codec_to_u8(codec: VideoCodec) -> u8 {
    match codec {
        VideoCodec::H264 => 1,
        VideoCodec::Hevc => 2,
        VideoCodec::Av1 => 3,
    }
}

fn u8_to_web_codec(code: u8) -> VideoCodec {
    match code {
        3 => VideoCodec::Av1,
        _ => VideoCodec::H264,
    }
}

struct PeerSlotGuard {
    gw: Arc<Str0mWebRtcGateway>,
    peer_id: u64,
    admin_session_id: Option<u64>,
}

impl Drop for PeerSlotGuard {
    fn drop(&mut self) {
        self.gw
            .active_peer_handles
            .lock()
            .unwrap()
            .remove(&self.peer_id);
        if let Some(sid) = self.admin_session_id
            && let Some(admin) = self
                .gw
                .admin_state
                .read()
                .unwrap()
                .as_ref()
                .and_then(Weak::upgrade)
        {
            let (auto_promote, allow_handoff) = {
                let s = admin.settings.read().unwrap();
                (
                    s.auto_promote_observer_on_disconnect,
                    s.allow_control_handoff,
                )
            };
            admin
                .control_arbiter
                .unregister(sid, auto_promote, allow_handoff);
            admin.active_sessions.write().unwrap().remove(&sid);
            admin.on_session_left();
        }
        let prev = self.gw.active_peers.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            let gw_stop = self.gw.clone();
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                rt.spawn_blocking(move || gw_stop.stop_standalone_media());
            } else {
                gw_stop.stop_standalone_media();
            }
        }
    }
}

impl Str0mWebRtcGateway {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        host_name: String,
        platform_os: &'static str,
        video_factory: Arc<dyn VideoPipelineFactory>,
        input: Arc<dyn InputInjector>,
        audio: Option<Arc<dyn AudioBackend>>,
        clipboard: Option<Arc<dyn ClipboardBackend>>,
        pairing: Arc<Mutex<PairingManager>>,
    ) -> Arc<Self> {
        ensure_str0m_crypto();
        // Compact 8-frame broadcast ring prevents multi-second latency buildup on slow peers.
        let (video_tx, _) = broadcast::channel(8);
        let (audio_tx, _) = broadcast::channel(32);
        let (clipboard_out_tx, _) = broadcast::channel(16);
        let (clipboard_image_out_tx, _) = broadcast::channel(8);
        let (chat_tx, _) = broadcast::channel(32);
        let (annotation_tx, _) = broadcast::channel(64);
        let (peer_shutdown_tx, _) = watch::channel(0u64);

        Arc::new_cyclic(|weak| Self {
            host_name,
            platform_os: platform_os.to_owned(),
            video_factory,
            input,
            audio,
            clipboard,
            gamepad: RwLock::new(None),
            privacy: RwLock::new(Arc::new(NoopPrivacyModeBackend)),
            admin_state: RwLock::new(None),
            virtual_camera: RwLock::new(Arc::new(NoopVirtualCameraBackend)),
            file_save_dir: RwLock::new(default_host_files_dir()),
            settings_provider: RwLock::new(None),
            pairing,
            video_tx,
            audio_tx,
            clipboard_out_tx,
            clipboard_image_out_tx,
            chat_tx,
            annotation_tx,
            active_peers: AtomicUsize::new(0),
            next_peer_id: AtomicU64::new(1),
            active_peer_handles: Mutex::new(HashMap::new()),
            peer_shutdown_tx,
            native_stream_count: AtomicUsize::new(0),
            native_video_codec: AtomicU8::new(0),
            preferred_web_codec: AtomicU8::new(1),
            standalone_media_running: AtomicBool::new(false),
            standalone_transitioning: AtomicBool::new(false),
            idr_requested: AtomicBool::new(false),
            last_standalone_pli_at: Mutex::new(None),
            standalone_media: Mutex::new(None),
            fallback_arbiter: OnceLock::new(),
            fallback_vmic_mixer: Arc::new(crate::SharedVirtualMicMixer::new()),
            argon2_sem: Arc::new(tokio::sync::Semaphore::new(4)),
            self_weak: weak.clone(),
        })
    }

    fn spawn_standalone_transition<F>(&self, work: F)
    where
        F: FnOnce(Arc<Self>) + Send + 'static,
    {
        let Some(gw) = self.self_weak.upgrade() else {
            self.standalone_transitioning
                .store(false, Ordering::Release);
            return;
        };
        let run = move || {
            work(Arc::clone(&gw));
            gw.standalone_transitioning.store(false, Ordering::Release);
        };
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn_blocking(run);
        } else if std::thread::Builder::new()
            .name("prismlink-webrtc-transition".into())
            .spawn(run)
            .is_err()
        {
            self.standalone_transitioning
                .store(false, Ordering::Release);
        }
    }

    fn owns_virtual_camera(&self, admin_session_id: Option<u64>) -> bool {
        let Some(sid) = admin_session_id else {
            return true;
        };
        let Some(admin) = self
            .admin_state
            .read()
            .unwrap()
            .as_ref()
            .and_then(Weak::upgrade)
        else {
            return true;
        };
        admin.vcam_owner_session_id.load(Ordering::Acquire) == sid
    }

    fn active_vmic_mixer(&self) -> Arc<crate::SharedVirtualMicMixer> {
        self.admin_state
            .read()
            .unwrap()
            .as_ref()
            .and_then(Weak::upgrade)
            .map(|a| a.vmic_mixer.clone())
            .unwrap_or_else(|| self.fallback_vmic_mixer.clone())
    }

    pub fn with_admin_state(self: Arc<Self>, admin: Weak<HostAdminState>) -> Arc<Self> {
        *self.admin_state.write().unwrap() = Some(admin);
        self
    }

    pub fn set_admin_state(&self, admin: Weak<HostAdminState>) {
        *self.admin_state.write().unwrap() = Some(admin);
    }

    pub fn with_gamepad(self: Arc<Self>, gp: Arc<dyn GamepadInjector>) -> Arc<Self> {
        *self.gamepad.write().unwrap() = Some(gp);
        self
    }

    pub fn with_privacy(self: Arc<Self>, privacy: Arc<dyn PrivacyModeBackend>) -> Arc<Self> {
        *self.privacy.write().unwrap() = privacy;
        self
    }

    pub fn broadcast_chat_json(&self, json: &str) {
        let _ = self.chat_tx.send(json.to_owned());
    }

    pub fn broadcast_annotation_json(&self, json: &str) {
        let _ = self.annotation_tx.send(json.to_owned());
    }

    /// Terminate all active WebRTC browser peers immediately (e.g. gateway stop or Admin disconnect-all).
    pub fn disconnect_all_peers(&self) -> usize {
        let count = self.active_peers.load(Ordering::Acquire);
        let next_gen = self.peer_shutdown_tx.borrow().wrapping_add(1);
        let _ = self.peer_shutdown_tx.send(next_gen);
        count
    }

    /// Terminate all active WebRTC browser peers authenticated via unattended password (M-2).
    pub fn disconnect_password_peers(&self) -> usize {
        let txs: Vec<watch::Sender<bool>> = self
            .active_peer_handles
            .lock()
            .unwrap()
            .values()
            .filter(|h| h.auth_via == "WebUnattendedPassword")
            .map(|h| h.kick_tx.clone())
            .collect();
        let count = txs.len();
        for tx in txs {
            let _ = tx.send(true);
        }
        count
    }

    pub fn with_settings_provider(
        self: Arc<Self>,
        provider: Arc<dyn Fn() -> PersistedHostSettings + Send + Sync>,
    ) -> Arc<Self> {
        *self.settings_provider.write().unwrap() = Some(provider);
        self
    }

    pub fn set_settings_provider(
        &self,
        provider: Arc<dyn Fn() -> PersistedHostSettings + Send + Sync>,
    ) {
        *self.settings_provider.write().unwrap() = Some(provider);
    }

    fn has_settings_provider(&self) -> bool {
        self.settings_provider.read().unwrap().is_some()
    }

    fn current_settings(&self) -> PersistedHostSettings {
        if let Some(provider) = self.settings_provider.read().unwrap().as_ref() {
            provider()
        } else {
            let mut d = PersistedHostSettings::default();
            if !self.host_name.is_empty() {
                d.host_name = self.host_name.clone();
            }
            d
        }
    }

    pub fn with_virtual_camera(self: Arc<Self>, vcam: Arc<dyn VirtualCameraBackend>) -> Arc<Self> {
        *self.virtual_camera.write().unwrap() = vcam;
        self
    }

    pub fn with_file_save_dir(self: Arc<Self>, dir: PathBuf) -> Arc<Self> {
        *self.file_save_dir.write().unwrap() = dir;
        self
    }

    pub fn active_peer_count(&self) -> usize {
        self.active_peers.load(Ordering::Acquire)
    }

    pub fn switch_standalone_display(&self, display_id: u32) {
        let _ = self.video_factory.select_display(display_id);
        let mut guard = self.standalone_media.lock().unwrap();
        let Some(active) = guard.as_mut() else {
            return;
        };
        if active.video_cfg.display_id == display_id {
            if let Some(vh) = &active.video_handle {
                vh.request_idr();
            }
            return;
        }
        // Check if an Admin-created virtual display overrides the video factory for this display_id.
        let override_factory = self
            .admin_state
            .read()
            .unwrap()
            .as_ref()
            .and_then(Weak::upgrade)
            .and_then(|admin| {
                admin
                    .active_virtual_display
                    .lock()
                    .unwrap()
                    .as_ref()
                    .filter(|vd| vd.display.display_id == display_id)
                    .and_then(|vd| vd.override_video_factory.clone())
            });
        let mut new_cfg = active.video_cfg.clone();
        new_cfg.display_id = display_id;
        // Stop old video pump and recreate cleanly on the requested display_id so PipeWire / DXGI / SCK rebinds!
        active.video_pump_stop.store(true, Ordering::Release);
        if let Some(old_vh) = active.video_handle.take() {
            let _ = old_vh.stop();
        }
        let video_pump_stop = Arc::new(AtomicBool::new(false));
        let factory = override_factory.unwrap_or_else(|| self.video_factory.clone());
        match spawn_video_media_thread(factory, new_cfg.clone()) {
            Ok((handle, rx)) => {
                handle.request_idr();
                let tx = self.video_tx.clone();
                let stop_flag = video_pump_stop.clone();
                std::thread::Builder::new()
                    .name("prismlink-web-video-fanout".into())
                    .spawn(move || {
                        while !stop_flag.load(Ordering::Acquire) {
                            match rx.recv_timeout(Duration::from_millis(50)) {
                                Ok(pkt) => {
                                    let _ = tx.send(pkt);
                                }
                                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                            }
                        }
                    })
                    .ok();
                active.video_handle = Some(handle);
                active.video_pump_stop = video_pump_stop;
                active.video_cfg = new_cfg;
                info!(
                    display_id,
                    "Switched standalone WebRTC video pipeline to display"
                );
            }
            Err(e) => {
                warn!(display_id, error = %e, "Failed switching standalone WebRTC video pipeline");
            }
        }
    }

    pub fn reconfigure_standalone_media(
        &self,
        width: Option<u32>,
        height: Option<u32>,
        fps: Option<u32>,
        bitrate_kbps: Option<u32>,
    ) {
        let mut guard = self.standalone_media.lock().unwrap();
        let Some(active) = guard.as_mut() else {
            return;
        };
        let mut new_cfg = active.video_cfg.clone();
        if let Some(w) = width {
            new_cfg.width = w.clamp(320, 3840) & !1;
        }
        if let Some(h) = height {
            new_cfg.height = h.clamp(240, 2160) & !1;
        }
        if let Some(f) = fps {
            new_cfg.fps = f.clamp(15, 120);
        }
        if let Some(br) = bitrate_kbps {
            new_cfg.target_bitrate_kbps = br.clamp(1_000, 100_000);
        }
        let geom_changed = new_cfg.width != active.video_cfg.width
            || new_cfg.height != active.video_cfg.height
            || new_cfg.fps != active.video_cfg.fps;
        if let Some(vh) = &active.video_handle {
            if geom_changed {
                vh.reconfigure(new_cfg.clone());
            } else if new_cfg.target_bitrate_kbps != active.video_cfg.target_bitrate_kbps {
                vh.set_target_bitrate_kbps(new_cfg.target_bitrate_kbps);
            }
        }
        active.video_cfg = new_cfg;
    }

    /// Ensure an on-demand standalone capture/encode pipeline is running when either no native
    /// client is active OR the active native client is streaming a codec incompatible with
    /// WebRTC browser peers (e.g. native HEVC while the browser negotiated H.264 or AV1).
    fn ensure_standalone_media_if_needed(
        &self,
        preferred_codec: VideoCodec,
        max_bitrate_kbps: u32,
    ) {
        let pref_u8 = video_codec_to_u8(preferred_codec);
        let mut guard = self.standalone_media.lock().unwrap();
        if guard.is_some() {
            self.standalone_media_running.store(true, Ordering::Release);
            return;
        }
        self.preferred_web_codec.store(pref_u8, Ordering::Release);
        let native_active = self.native_stream_count.load(Ordering::Acquire) > 0;
        let native_codec = self.native_video_codec.load(Ordering::Acquire);
        if native_active && native_codec == pref_u8 {
            return;
        }

        // Respect the exact codec negotiated by the WebRTC SDP Answer (`H264` or `Av1`);
        // on No-GPU Linux hosts `libsvtav1` handles `Av1` for fresh Firefox peers without OpenH264.
        let codec = preferred_codec;

        let (w, h, fps) = self
            .video_factory
            .probe_displays()
            .ok()
            .and_then(|d| d.into_iter().next())
            .map(|d| {
                (
                    d.width.min(1920),
                    d.height.min(1080),
                    (d.refresh_mhz / 1000).clamp(30, 60),
                )
            })
            .unwrap_or((1920, 1080, 60));

        let cfg = StreamVideoConfig {
            display_id: 0,
            width: w,
            height: h,
            fps,
            codec,
            chroma: ChromaSubsampling::Yuv420,
            color_space: ColorSpace::Bt709Sdr,
            target_bitrate_kbps: max_bitrate_kbps.clamp(2_000, 45_000),
            intra_refresh: true,
            static_frame_downclock: true,
            constant_fps: false,
        };

        let video_pump_stop = Arc::new(AtomicBool::new(false));
        let audio_pump_stop = Arc::new(AtomicBool::new(false));

        let video_handle = match spawn_video_media_thread(self.video_factory.clone(), cfg.clone()) {
            Ok((handle, rx)) => {
                let tx = self.video_tx.clone();
                let stop_flag = video_pump_stop.clone();
                let idr_flag = Arc::new(AtomicBool::new(false));
                let _ = idr_flag;
                std::thread::Builder::new()
                    .name("prismlink-web-video-fanout".into())
                    .spawn(move || {
                        while !stop_flag.load(Ordering::Acquire) {
                            match rx.recv_timeout(Duration::from_millis(50)) {
                                Ok(pkt) => {
                                    let _ = tx.send(pkt);
                                }
                                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                            }
                        }
                    })
                    .ok();
                info!(
                    ?codec,
                    width = w,
                    height = h,
                    fps,
                    "Started standalone WebRTC video pipeline"
                );
                Some(handle)
            }
            Err(e) => {
                warn!(error = %e, "Standalone WebRTC video pipeline failed to start");
                None
            }
        };

        let audio_handle = if let Some(audio_backend) = &self.audio {
            let (pcm_tx, pcm_rx) = crossbeam_channel::bounded::<AudioPcmFrame>(16);
            match audio_backend.start_system_capture(
                AudioCaptureConfig {
                    sample_rate_hz: 48_000,
                    layout: AudioChannelLayout::Stereo20,
                    frame_duration_ms: 20,
                    bitrate_kbps: 128,
                    preferred_device: self.current_settings().preferred_audio_device,
                },
                pcm_tx,
            ) {
                Ok(handle) => {
                    let tx = self.audio_tx.clone();
                    let stop_flag = audio_pump_stop.clone();
                    std::thread::Builder::new()
                        .name("prismlink-web-audio-fanout".into())
                        .spawn(move || {
                            let Ok(mut enc) = OpusAudioEncoder::new(48_000, 2, 128, 10) else {
                                return;
                            };
                            // Accumulate arbitrary OS callback chunk sizes into exact 20ms stereo frames (960*2 floats).
                            const FRAME_SAMPLES_PER_CH: usize = 960;
                            const FRAME_FLOATS: usize = FRAME_SAMPLES_PER_CH * 2;
                            let mut accum: Vec<f32> = Vec::with_capacity(FRAME_FLOATS * 2);
                            let mut ts_48k: u32 = 0;
                            while !stop_flag.load(Ordering::Acquire) {
                                match pcm_rx.recv_timeout(Duration::from_millis(50)) {
                                    Ok(frame) => {
                                        let src_ch = usize::from(frame.channels);
                                        if src_ch == 0 {
                                            continue;
                                        }
                                        if src_ch == 2 {
                                            accum.extend_from_slice(&frame.samples);
                                        } else {
                                            let remixed =
                                                remix_interleaved_f32(&frame.samples, src_ch, 2);
                                            accum.extend_from_slice(&remixed);
                                        }
                                        while accum.len() >= FRAME_FLOATS {
                                            if let Ok(opus) = enc.encode_f32(&accum[..FRAME_FLOATS])
                                            {
                                                let _ = tx.send(BroadcastAudioChunk {
                                                    opus,
                                                    timestamp_48k: ts_48k,
                                                });
                                            }
                                            accum.drain(..FRAME_FLOATS);
                                            ts_48k =
                                                ts_48k.wrapping_add(FRAME_SAMPLES_PER_CH as u32);
                                        }
                                    }
                                    Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                                    Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                                }
                            }
                        })
                        .ok();
                    Some(handle)
                }
                Err(e) => {
                    warn!(error = %e, "Standalone WebRTC audio capture unavailable");
                    None
                }
            }
        } else {
            None
        };

        *guard = Some(StandaloneMediaGuard {
            video_handle,
            video_cfg: cfg,
            video_pump_stop,
            audio_handle,
            audio_pump_stop,
        });
        self.standalone_media_running.store(true, Ordering::Release);
    }

    fn stop_standalone_media(&self) {
        let mut guard = self.standalone_media.lock().unwrap();
        // Guard against deferred `PeerSlotGuard::drop` stopping a newly connected peer's stream (M-3).
        if self.active_peers.load(Ordering::Acquire) > 0 {
            return;
        }
        if let Some(active) = guard.take() {
            self.standalone_media_running
                .store(false, Ordering::Release);
            info!("Stopping standalone WebRTC media pipeline");
            drop(guard);
            active.stop();
        }
    }

    fn stop_standalone_media_for_native_reuse(&self) {
        let mut guard = self.standalone_media.lock().unwrap();
        if self.native_stream_count.load(Ordering::Acquire) == 0 {
            return;
        }
        let pref = self.preferred_web_codec.load(Ordering::Acquire);
        if self.native_video_codec.load(Ordering::Acquire) != pref {
            return;
        }
        if let Some(active) = guard.take() {
            self.standalone_media_running
                .store(false, Ordering::Release);
            info!("Stopping standalone WebRTC media pipeline (reusing compatible native stream)");
            drop(guard);
            active.stop();
        }
    }

    fn request_keyframe_from_peer(&self, is_controller: bool) {
        let cooldown = if is_controller {
            Duration::from_millis(250)
        } else {
            Duration::from_millis(1500)
        };
        {
            let mut last = self.last_standalone_pli_at.lock().unwrap();
            let now = Instant::now();
            if last.is_some_and(|t| now.duration_since(t) < cooldown) {
                return;
            }
            *last = Some(now);
        }
        self.idr_requested.store(true, Ordering::Release);
        if let Some(guard) = self.standalone_media.lock().unwrap().as_ref()
            && let Some(vh) = &guard.video_handle
        {
            vh.request_idr();
        }
    }

    /// Start the HTTP/HTTPS signaling & embedded Vite UI server.
    pub async fn start_http_server(
        self: &Arc<Self>,
        bind_addr: SocketAddr,
        tls_cert: Option<&Path>,
        tls_key: Option<&Path>,
    ) -> Result<RunningWebRtcGateway, HostError> {
        let listener = TcpListener::bind(bind_addr).await?;
        let local_addr = listener.local_addr()?;

        let tls_acceptor = match (tls_cert, tls_key) {
            (Some(cert_p), Some(key_p)) => Some(load_web_tls_acceptor(cert_p, key_p)?),
            _ => None,
        };
        let is_https = tls_acceptor.is_some();

        // Forward Host local clipboard text changes to active browser WebRTC DataChannels
        // strictly enforcing live Host clipboard policy & direction (R2-H5).
        let clip_task = self.clipboard.as_ref().map(|cb| {
            let mut rx = cb.subscribe_local_changes();
            let cb_ref = cb.clone();
            let out_tx = self.clipboard_out_tx.clone();
            let img_tx = self.clipboard_image_out_tx.clone();
            let gw_clip = Arc::clone(self);
            tokio::spawn(async move {
                loop {
                    let offer = match rx.recv().await {
                        Ok(o) => o,
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    };
                    let hset = gw_clip.current_settings();
                    if !hset.clipboard_enabled || hset.clipboard_direction == "client_to_host" {
                        continue;
                    }
                    let max_clip_bytes =
                        (hset.clipboard_max_mb.clamp(1, 256) as usize) * 1024 * 1024;
                    let has_text = offer.formats.iter().any(|f| {
                        f.mime_type == "text/plain;charset=utf-8" || f.mime_type == "text/plain"
                    });
                    if has_text
                        && let Ok(bytes) = cb_ref
                            .read_offered_mime(&offer, "text/plain;charset=utf-8")
                            .await
                        && bytes.len() <= max_clip_bytes
                        && let Ok(text) = String::from_utf8(bytes.to_vec())
                    {
                        let _ = out_tx.send(text);
                    }
                    let has_png = offer.formats.iter().any(|f| f.mime_type == "image/png");
                    if has_png
                        && let Ok(bytes) = cb_ref.read_offered_mime(&offer, "image/png").await
                        && bytes.len() <= max_clip_bytes.min(8 * 1024 * 1024)
                        && bytes.starts_with(b"\x89PNG\r\n\x1a\n")
                    {
                        let _ = img_tx.send(encode_base64(&bytes));
                    }
                }
            })
        });

        let gw = Arc::clone(self);
        let server_task = tokio::spawn(async move {
            let scheme = if is_https { "https" } else { "http" };
            info!(
                url = %format!("{scheme}://{local_addr}"),
                "Built-in str0m WebRTC Lite Web portal listening"
            );
            let conn_sem = Arc::new(tokio::sync::Semaphore::new(64));
            loop {
                let (tcp, peer_addr) = match listener.accept().await {
                    Ok(pair) => pair,
                    Err(e) => {
                        warn!(error = %e, "WebRTC HTTP accept failed");
                        continue;
                    }
                };
                let Ok(permit) = conn_sem.clone().try_acquire_owned() else {
                    drop(tcp);
                    continue;
                };
                let gw_conn = gw.clone();
                let tls_conn = tls_acceptor.clone();
                tokio::spawn(async move {
                    let _permit = permit;
                    if let Some(acceptor) = tls_conn {
                        match tokio::time::timeout(Duration::from_secs(5), acceptor.accept(tcp))
                            .await
                        {
                            Ok(Ok(tls_stream)) => {
                                handle_http_connection(gw_conn, tls_stream, peer_addr, true).await;
                            }
                            Ok(Err(e)) => {
                                debug!(%peer_addr, error = %e, "Web HTTPS handshake failed");
                            }
                            Err(_) => {
                                debug!(%peer_addr, "Web HTTPS handshake timed out");
                            }
                        }
                    } else {
                        handle_http_connection(gw_conn, tcp, peer_addr, false).await;
                    }
                });
            }
        });

        Ok(RunningWebRtcGateway {
            local_addr,
            is_https,
            server_task,
            clip_task,
            gateway: Arc::clone(self),
        })
    }

    async fn accept_webrtc_offer(
        self: &Arc<Self>,
        peer_ip: IpAddr,
        is_https: bool,
        req: WebRtcOfferRequest,
    ) -> Result<(u16, String), (u16, String)> {
        let now = Instant::now();
        let hset = self.current_settings();
        let auth_via: &'static str;
        if let Some(ref submitted_pw) = req.unattended_password
            && !submitted_pw.is_empty()
        {
            if !is_https {
                return Err((
                    403,
                    serde_json::json!({
                        "error": "https_required_for_password",
                        "detail": "unattended_password requires HTTPS; use 60s PIN over HTTP or generate self-signed HTTPS in /admin"
                    })
                    .to_string(),
                ));
            }
            let reserved = {
                let mut mgr = self.pairing.lock().unwrap();
                if let Some(retry_after_secs) = mgr.check_password_rate_limit(peer_ip, None, now) {
                    Err((
                        429,
                        serde_json::json!({
                            "error": "too_many_attempts",
                            "retry_after_secs": retry_after_secs
                        })
                        .to_string(),
                    ))
                } else if hset.unattended_password_hash.is_some() {
                    // Anti-TOCTOU: reserve an attempt before Argon2id runs so parallel bursts
                    // cannot exceed per-IP or global limits (H-6 / H-4).
                    mgr.reserve_password_attempt(peer_ip, None, now);
                    Ok(())
                } else {
                    mgr.reserve_password_attempt(peer_ip, None, now);
                    Err((
                        401,
                        r#"{"error":"unattended_password_not_configured"}"#.to_owned(),
                    ))
                }
            };
            reserved?;
            let phc_hash = hset.unattended_password_hash.clone().unwrap();
            let Ok(Ok(_argon2_permit)) = tokio::time::timeout(
                Duration::from_secs(2),
                self.argon2_sem.clone().acquire_owned(),
            )
            .await
            else {
                // Roll back only the single reserved attempt — NEVER wipe prior strikes (H-1).
                self.pairing
                    .lock()
                    .unwrap()
                    .rollback_password_attempt(peer_ip, None);
                return Err((
                    429,
                    serde_json::json!({
                        "error": "too_many_attempts",
                        "retry_after_secs": 2
                    })
                    .to_string(),
                ));
            };
            let pw_owned = submitted_pw.clone();
            let verified = tokio::task::spawn_blocking(move || {
                verify_unattended_password_hash(&pw_owned, &phc_hash)
            })
            .await
            .unwrap_or(false);
            if verified {
                self.pairing
                    .lock()
                    .unwrap()
                    .record_password_success(peer_ip, None);
                auth_via = "WebUnattendedPassword";
            } else {
                return Err((401, r#"{"error":"invalid_unattended_password"}"#.to_owned()));
            }
        } else {
            match self
                .pairing
                .lock()
                .unwrap()
                .verify_web_pin_for_ip(now, peer_ip, &req.pin)
            {
                WebPinResult::Accepted => {
                    auth_via = "WebPin";
                }
                WebPinResult::RateLimited { retry_after_secs } => {
                    return Err((
                        429,
                        serde_json::json!({
                            "error": "too_many_attempts",
                            "retry_after_secs": retry_after_secs
                        })
                        .to_string(),
                    ));
                }
                WebPinResult::Invalid => {
                    return Err((401, r#"{"error":"invalid_or_expired_pin"}"#.to_owned()));
                }
            }
        }

        // Enforce Host-side session approval gate for browser sessions when configured (Phase 10A).
        let mut approved_perms = SessionPermissions::default();
        let client_display_name = req
            .client_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Web Browser")
            .chars()
            .take(64)
            .collect::<String>();
        let admin_opt = if hset.require_session_approval {
            self.admin_state
                .read()
                .unwrap()
                .as_ref()
                .and_then(Weak::upgrade)
        } else {
            None
        };
        if let Some(admin_arc) = admin_opt {
            let admin_helper = HostAdminHandle::new(admin_arc.clone());
            let synthetic_id = NodeId::from_ed25519_pubkey(&sha256_bytes(
                format!("web:{peer_ip}:{client_display_name}").as_bytes(),
            ));
            let (req_id, approval_rx) = admin_helper.register_pending_approval(
                &synthetic_id,
                &client_display_name,
                SocketAddr::new(peer_ip, 0),
                auth_via,
                Duration::from_secs(30),
                None,
            );
            match tokio::time::timeout(Duration::from_secs(30), approval_rx).await {
                Ok(Ok(ApprovalDecision::Accept(perms))) => {
                    approved_perms = perms;
                }
                Ok(Ok(ApprovalDecision::Reject(reason))) => {
                    return Err((
                        403,
                        serde_json::json!({ "error": "approval_denied", "detail": reason })
                            .to_string(),
                    ));
                }
                Ok(Err(_)) => {
                    return Err((
                        403,
                        r#"{"error":"approval_denied","detail":"approval request cancelled"}"#
                            .to_owned(),
                    ));
                }
                Err(_) => {
                    admin_helper.remove_pending_approval(&req_id);
                    return Err((
                        403,
                        r#"{"error":"approval_denied","detail":"host approval timed out (30s)"}"#
                            .to_owned(),
                    ));
                }
            }
        }

        // Atomically reserve a WebRTC peer slot (eliminates TOCTOU race and panic slot leaks; R2-H1).
        let reserved = {
            let mut cur = self.active_peers.load(Ordering::Acquire);
            loop {
                if cur >= MAX_WEBRTC_PEERS {
                    break false;
                }
                match self.active_peers.compare_exchange_weak(
                    cur,
                    cur + 1,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => break true,
                    Err(actual) => cur = actual,
                }
            }
        };
        if !reserved {
            return Err((
                503,
                serde_json::json!({
                    "error": "max_web_peers_reached",
                    "limit": MAX_WEBRTC_PEERS
                })
                .to_string(),
            ));
        }
        let peer_id = self.next_peer_id.fetch_add(1, Ordering::Relaxed);
        let admin_session_id = 0x5745_4200_0000_0000u64 | (peer_id & 0x0000_FFFF_FFFF);
        let (peer_kick_tx, peer_kick_rx) = watch::channel(false);
        let (permissions_tx, permissions_rx) = watch::channel(approved_perms);
        let (admin_chat_tx, admin_chat_rx) =
            mpsc::channel::<ChatLogEntry>(crate::admin_http::ROOM_CHAT_CHANNEL_CAP);
        let chat_history = Arc::new(Mutex::new(VecDeque::with_capacity(64)));

        self.active_peer_handles.lock().unwrap().insert(
            peer_id,
            ActiveWebPeerHandle {
                auth_via,
                kick_tx: peer_kick_tx.clone(),
            },
        );
        // Register active WebRTC peer in unified `admin_state.active_sessions` and `ControlArbiter`
        // so `/admin`, Native clients, and WebRTC peers share one authoritative single controller.
        let mut effective_perms = approved_perms;
        let mut initial_control_snap: Option<crate::ControlStateSnapshot> = None;
        let mut arbiter_ev_rx: Option<mpsc::UnboundedReceiver<crate::ControlArbiterEvent>> = None;
        let (registered_admin_sid, initial_chat_replay) = if let Some(admin) = self
            .admin_state
            .read()
            .unwrap()
            .as_ref()
            .and_then(Weak::upgrade)
        {
            let (max_sessions, allow_handoff) = {
                let s = admin.settings.read().unwrap();
                (
                    s.max_concurrent_sessions.clamp(1, 16) as usize,
                    s.allow_control_handoff,
                )
            };
            let (eff, snap, ev_rx) = match admin.control_arbiter.try_register(
                admin_session_id,
                client_display_name.clone(),
                approved_perms,
                true,
                permissions_tx.clone(),
                allow_handoff,
                max_sessions,
            ) {
                Ok(reg) => reg,
                Err(_) => {
                    self.active_peer_handles.lock().unwrap().remove(&peer_id);
                    self.active_peers.fetch_sub(1, Ordering::AcqRel);
                    return Err((
                        503,
                        serde_json::json!({
                            "error": "max_concurrent_sessions_reached",
                            "limit": max_sessions
                        })
                        .to_string(),
                    ));
                }
            };
            effective_perms = eff;
            initial_control_snap = Some(snap);
            arbiter_ev_rx = Some(ev_rx);

            let synthetic_node = NodeId::from_ed25519_pubkey(&sha256_bytes(
                format!("web:{peer_ip}:{peer_id}").as_bytes(),
            ));
            let trust_src = if auth_via == "WebUnattendedPassword" {
                crate::pairing::TrustSource::UnattendedPassword
            } else {
                crate::pairing::TrustSource::PairingPin
            };
            admin.active_sessions.write().unwrap().insert(
                admin_session_id,
                ActiveNativeSessionEntry {
                    info: ActiveSessionInfo {
                        session_id: admin_session_id.to_string(),
                        client_name: client_display_name.clone(),
                        peer_addr: peer_ip.to_string(),
                        link_profile: if is_https { "WebHTTPS" } else { "WebHTTP" }.to_owned(),
                        transport: "webrtc-str0m".to_owned(),
                        connected_since_unix: unix_now_secs(),
                        permissions: approved_perms,
                        is_controller: admin.control_arbiter.is_controller(admin_session_id),
                    },
                    client_node_id: synthetic_node,
                    auth_source: trust_src,
                    kick_tx: peer_kick_tx,
                    permissions_tx,
                    file_send_tx: None,
                    chat_tx: admin_chat_tx,
                },
            );
            let replay = admin.on_session_joined(None);
            (Some(admin_session_id), replay)
        } else {
            (None, Vec::new())
        };
        let slot_guard = PeerSlotGuard {
            gw: Arc::clone(self),
            peer_id,
            admin_session_id: registered_admin_sid,
        };

        let preferred_codec = match req.preferred_codec.as_deref() {
            Some("av1") => VideoCodec::Av1,
            _ => VideoCodec::H264,
        };
        let max_bitrate_kbps = req.max_bitrate_kbps.unwrap_or(20_000);

        // Bind a tuned UDP socket (4-8 MiB SO_RCVBUF/SO_SNDBUF) on 0.0.0.0:0 so IDR bursts never drop.
        let (udp, _) = bind_tuned_udp_socket(
            SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0),
            RECOMMENDED_UDP_BUF_BYTES,
        )
        .map_err(|e| {
            (
                500,
                serde_json::json!({ "error": format!("udp_bind: {e}") }).to_string(),
            )
        })?;
        let udp_local = udp.local_addr().map_err(|e| {
            (
                500,
                serde_json::json!({ "error": format!("udp_local_addr: {e}") }).to_string(),
            )
        })?;

        let mut rtc = Rtc::builder()
            .clear_codecs()
            .enable_h264(true)
            .enable_av1(true)
            .enable_opus(true, false)
            .build(Instant::now());

        // Advertise concrete local host candidates (routed LAN/Tailscale IPv4 + loopback)
        let local_cands = collect_ice_host_candidates(udp_local, peer_ip);
        let primary_non_loopback = local_cands
            .iter()
            .find(|a| !a.ip().is_loopback())
            .copied()
            .unwrap_or_else(|| SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), udp_local.port()));
        for addr in local_cands {
            if let Ok(cand) = Candidate::host(addr, "udp") {
                rtc.add_local_candidate(cand);
            }
        }

        let offer = SdpOffer::from_sdp_string(&req.sdp).map_err(|e| {
            (
                400,
                serde_json::json!({ "error": format!("invalid_sdp_offer: {e}") }).to_string(),
            )
        })?;
        let answer = rtc.sdp_api().accept_offer(offer).map_err(|e| {
            (
                400,
                serde_json::json!({ "error": format!("accept_offer: {e}") }).to_string(),
            )
        })?;
        let answer_sdp = answer.to_sdp_string();
        // Honor the codec actually negotiated in SDP Answer (e.g., fresh Linux Firefox without
        // Cisco OpenH264 negotiates AV1 while Chrome/Safari negotiate H.264).
        let negotiated_web_codec = if answer_sdp.contains("H264/90000")
            && (preferred_codec == VideoCodec::H264 || !answer_sdp.contains("AV1/90000"))
        {
            VideoCodec::H264
        } else if answer_sdp.contains("AV1/90000") {
            VideoCodec::Av1
        } else {
            preferred_codec
        };

        let gw = Arc::clone(self);
        tokio::spawn(async move {
            let _slot_guard = slot_guard;
            run_str0m_peer_loop(
                gw,
                rtc,
                udp,
                udp_local,
                primary_non_loopback,
                negotiated_web_codec,
                max_bitrate_kbps,
                effective_perms,
                peer_ip,
                client_display_name,
                registered_admin_sid,
                initial_control_snap,
                arbiter_ev_rx,
                peer_kick_rx,
                permissions_rx,
                admin_chat_rx,
                chat_history,
                initial_chat_replay,
            )
            .await;
        });

        let codec_label = match negotiated_web_codec {
            VideoCodec::Av1 => "AV1",
            _ => "H264",
        };
        let body = serde_json::to_string(&WebRtcAnswerResponse {
            sdp: answer_sdp,
            codec: codec_label.to_owned(),
            permissions: effective_perms,
        })
        .unwrap_or_else(|_| "{}".to_owned());
        Ok((200, body))
    }
}

impl WebRtcGatewayHook for Str0mWebRtcGateway {
    fn is_enabled(&self) -> bool {
        true
    }

    fn publish_encoded_video(&self, packet: &EncodedPacket) {
        let pkt_codec = video_codec_to_u8(packet.codec);
        self.native_video_codec.store(pkt_codec, Ordering::Release);
        if self.active_peers.load(Ordering::Acquire) == 0 {
            return;
        }
        let web_codec = self.preferred_web_codec.load(Ordering::Acquire);
        let compatible = packet.codec != VideoCodec::Hevc && pkt_codec == web_codec;
        if compatible {
            if self.standalone_media_running.load(Ordering::Acquire)
                && self
                    .standalone_transitioning
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
            {
                self.spawn_standalone_transition(|gw| {
                    gw.stop_standalone_media_for_native_reuse();
                });
            }
            let _ = self.video_tx.send(packet.clone());
        } else if !self.standalone_media_running.load(Ordering::Acquire)
            && self
                .standalone_transitioning
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        {
            // Native client is streaming a codec WebRTC browsers cannot decode (e.g. HEVC):
            // keep the browser live via an isolated standalone H.264/AV1 pipeline off the fan-out thread.
            let target_codec = u8_to_web_codec(web_codec);
            info!(
                native_codec = ?packet.codec,
                web_codec = ?target_codec,
                "Native stream codec incompatible with WebRTC peer; activating standalone WebRTC pipeline"
            );
            self.spawn_standalone_transition(move |gw| {
                gw.ensure_standalone_media_if_needed(target_codec, 20_000);
            });
        }
    }

    fn publish_encoded_audio(&self, opus_payload: &[u8], timestamp_48k: u32) {
        if self.active_peers.load(Ordering::Acquire) > 0
            && !self.standalone_media_running.load(Ordering::Acquire)
        {
            let _ = self.audio_tx.send(BroadcastAudioChunk {
                opus: Bytes::copy_from_slice(opus_payload),
                timestamp_48k,
            });
        }
    }

    fn set_native_stream_active(&self, active: bool) {
        if active {
            self.native_stream_count.fetch_add(1, Ordering::AcqRel);
            // Do NOT unconditionally tear down standalone WebRTC media here: wait until the first
            // `publish_encoded_video` confirms the native codec matches WebRTC peers (H.264/AV1),
            // otherwise a native HEVC session would black-screen connected browser clients.
        } else {
            let mut cur = self.native_stream_count.load(Ordering::Acquire);
            let remaining = loop {
                let next = cur.saturating_sub(1);
                match self.native_stream_count.compare_exchange_weak(
                    cur,
                    next,
                    Ordering::AcqRel,
                    Ordering::Acquire,
                ) {
                    Ok(_) => break next,
                    Err(actual) => cur = actual,
                }
            };
            if remaining == 0 {
                self.native_video_codec.store(0, Ordering::Release);
                if self.active_peers.load(Ordering::Acquire) > 0
                    && self
                        .standalone_transitioning
                        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok()
                {
                    // Last native client disconnected while browser peers remain -> spin up standalone loop off-thread
                    let pref = u8_to_web_codec(self.preferred_web_codec.load(Ordering::Acquire));
                    self.spawn_standalone_transition(move |gw| {
                        gw.ensure_standalone_media_if_needed(pref, 20_000);
                    });
                }
            }
        }
    }

    fn take_idr_request(&self) -> bool {
        self.idr_requested.swap(false, Ordering::AcqRel)
    }
}

pub struct RunningWebRtcGateway {
    pub local_addr: SocketAddr,
    pub is_https: bool,
    server_task: tokio::task::JoinHandle<()>,
    clip_task: Option<tokio::task::JoinHandle<()>>,
    gateway: Arc<Str0mWebRtcGateway>,
}

impl RunningWebRtcGateway {
    pub fn stop(self) {
        self.server_task.abort();
        if let Some(ct) = self.clip_task {
            ct.abort();
        }
        self.gateway.disconnect_all_peers();
        self.gateway.stop_standalone_media();
    }
}

#[derive(Debug, Deserialize)]
struct WebRtcOfferRequest {
    #[serde(default)]
    pin: String,
    #[serde(default)]
    unattended_password: Option<String>,
    #[serde(default)]
    client_name: Option<String>,
    sdp: String,
    preferred_codec: Option<String>,
    max_bitrate_kbps: Option<u32>,
}

#[derive(Debug, Serialize)]
struct WebRtcAnswerResponse {
    sdp: String,
    codec: String,
    permissions: SessionPermissions,
}

#[derive(Debug, Serialize)]
struct WebStatusResponse {
    host_name: String,
    platform_os: String,
    codecs: Vec<String>,
    pin_required: bool,
    is_https: bool,
    unattended_password_accepted: bool,
    unattended_password_over_https_only: bool,
    require_session_approval: bool,
    privacy_supported: bool,
    gamepad_supported: bool,
    allow_file_browser_delete: bool,
}

/// Per AOM AV1 RTP Payload Spec §5, `OBU_TEMPORAL_DELIMITER` (type 2, typically `[0x12, 0x00]`)
/// MUST NOT be sent in RTP payloads; stripping it ensures `str0m`'s `Av1Packetizer` sees
/// `ObuType::SequenceHeader` at `obus[0]` and sets the RTP aggregation `N` (keyframe) bit.
fn strip_leading_av1_temporal_delimiter(mut bytes: &[u8]) -> &[u8] {
    while !bytes.is_empty() {
        let hdr = bytes[0];
        let obu_type = (hdr >> 3) & 0x0F;
        if obu_type != 2 {
            break;
        }
        let has_ext = (hdr & 0x04) != 0;
        let has_size = (hdr & 0x02) != 0;
        let mut pos = 1 + usize::from(has_ext);
        if pos > bytes.len() {
            break;
        }
        if has_size {
            // Decode LEB128 size of the temporal delimiter (normally 0 -> 1 byte)
            let mut size: usize = 0;
            let mut shift = 0;
            while pos < bytes.len() && shift < 28 {
                let b = bytes[pos];
                pos += 1;
                size |= usize::from(b & 0x7F) << shift;
                if (b & 0x80) == 0 {
                    break;
                }
                shift += 7;
            }
            pos = pos.saturating_add(size).min(bytes.len());
        }
        bytes = &bytes[pos..];
    }
    bytes
}

fn collect_ice_host_candidates(local: SocketAddr, peer_ip: IpAddr) -> Vec<SocketAddr> {
    let mut addrs = Vec::new();
    let port = local.port();
    if !local.ip().is_unspecified() {
        addrs.push(local);
        return addrs;
    }
    // Discover primary outbound IPv4 towards peer (or default route) without sending any packets
    let probe_target = if peer_ip.is_ipv4() && !peer_ip.is_loopback() {
        SocketAddr::new(peer_ip, 53)
    } else {
        SocketAddr::new(IpAddr::V4(Ipv4Addr::new(8, 8, 8, 8)), 53)
    };
    if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0")
        && sock.connect(probe_target).is_ok()
        && let Ok(la) = sock.local_addr()
        && !la.ip().is_unspecified()
    {
        addrs.push(SocketAddr::new(la.ip(), port));
    }
    let loopback = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    if !addrs.contains(&loopback) {
        addrs.push(loopback);
    }
    addrs
}

#[allow(clippy::too_many_arguments)]
async fn run_str0m_peer_loop(
    gw: Arc<Str0mWebRtcGateway>,
    mut rtc: Rtc,
    udp: UdpSocket,
    udp_local: SocketAddr,
    primary_non_loopback: SocketAddr,
    negotiated_web_codec: VideoCodec,
    max_bitrate_kbps: u32,
    approved_perms: SessionPermissions,
    peer_ip: IpAddr,
    client_name: String,
    admin_session_id: Option<u64>,
    mut initial_control_snap: Option<crate::ControlStateSnapshot>,
    mut arbiter_ev_rx: Option<mpsc::UnboundedReceiver<crate::ControlArbiterEvent>>,
    mut peer_kick_rx: watch::Receiver<bool>,
    mut permissions_rx: watch::Receiver<SessionPermissions>,
    mut admin_chat_rx: mpsc::Receiver<ChatLogEntry>,
    chat_history: Arc<Mutex<VecDeque<ChatLogEntry>>>,
    mut initial_chat_replay: Vec<ChatLogEntry>,
) {
    let mut video_rx = gw.video_tx.subscribe();
    let mut audio_rx = gw.audio_tx.subscribe();
    let mut clip_out_rx = gw.clipboard_out_tx.subscribe();
    let mut clip_img_rx = gw.clipboard_image_out_tx.subscribe();
    let mut chat_rx = gw.chat_tx.subscribe();
    let mut annotation_rx = gw.annotation_tx.subscribe();
    let mut peer_shutdown_rx = gw.peer_shutdown_tx.subscribe();

    let mut video_mid: Option<Mid> = None;
    let mut audio_mid: Option<Mid> = None;
    let mut control_cid: Option<str0m::channel::ChannelId> = None;

    // Optional browser uplink microphone -> Host-wide `SharedVirtualMicMixer` (supports
    // multi-controller simultaneous voice mixing across Native + WebRTC peers!).
    let vmic_source_id: u64 = admin_session_id.unwrap_or_else(|| {
        0x8000_0000_0000_0000u64 | gw.next_peer_id.fetch_add(1, Ordering::Relaxed)
    });
    struct VmicSessionGuard {
        mixer: Arc<crate::SharedVirtualMicMixer>,
        source_id: u64,
    }
    impl Drop for VmicSessionGuard {
        fn drop(&mut self) {
            let mixer = self.mixer.clone();
            let sid = self.source_id;
            if let Ok(rt) = tokio::runtime::Handle::try_current() {
                rt.spawn_blocking(move || mixer.remove_session(sid));
            } else {
                mixer.remove_session(sid);
            }
        }
    }
    let _vmic_guard = VmicSessionGuard {
        mixer: gw.active_vmic_mixer(),
        source_id: vmic_source_id,
    };
    let mut mic_decoder = OpusAudioDecoder::new(48_000, 1).ok();
    let mut peer_state = WebPeerState::default();
    peer_state.host_perms = approved_perms;
    peer_state.peer_ip = Some(peer_ip);
    peer_state.client_name = client_name;
    peer_state.admin_session_id = admin_session_id;
    peer_state.chat_history = Some(chat_history);
    peer_state.on_drop_gw = Some(gw.clone());

    let mut udp_buf = vec![0u8; 2048];
    let mut chunk_scratch = vec![0u8; 16 * 1024];
    let mut pending_replies = VecDeque::new();

    loop {
        // 1. Drain all str0m outputs until Output::Timeout
        let next_timeout = loop {
            match rtc.poll_output() {
                Ok(Output::Timeout(t)) => break t,
                Ok(Output::Transmit(t)) => {
                    let _ = udp.send_to(&t.contents, t.destination).await;
                }
                Ok(Output::Event(ev)) => match ev {
                    Event::Connected => {
                        info!("WebRTC browser peer DTLS/ICE connected");
                        let gw_bg = Arc::clone(&gw);
                        tokio::task::spawn_blocking(move || {
                            gw_bg.ensure_standalone_media_if_needed(
                                negotiated_web_codec,
                                max_bitrate_kbps,
                            );
                        });
                        gw.request_keyframe_from_peer(true);
                    }
                    Event::MediaAdded(m) => match m.kind {
                        MediaKind::Video => {
                            if video_mid.is_none() {
                                video_mid = Some(m.mid);
                            }
                            gw.request_keyframe_from_peer(true);
                        }
                        MediaKind::Audio => {
                            if audio_mid.is_none() {
                                audio_mid = Some(m.mid);
                            }
                        }
                    },
                    Event::KeyframeRequest(_) => {
                        let is_ctrl = !peer_state.effective_view_only();
                        gw.request_keyframe_from_peer(is_ctrl);
                    }
                    Event::ChannelOpen(cid, label) => {
                        info!(%label, "WebRTC control DataChannel open");
                        if label == "prismlink-control"
                            || (control_cid.is_none() && label != "prismlink-input-fast")
                        {
                            control_cid = Some(cid);
                            let mut displays =
                                gw.video_factory.probe_displays().unwrap_or_default();
                            if let Some(admin) = gw
                                .admin_state
                                .read()
                                .unwrap()
                                .as_ref()
                                .and_then(Weak::upgrade)
                                && let Some(vd) =
                                    admin.active_virtual_display.lock().unwrap().as_ref()
                                && !displays
                                    .iter()
                                    .any(|d| d.display_id == vd.display.display_id)
                            {
                                displays.push(vd.display.clone());
                            }
                            let perms_msg = serde_json::json!({
                                "type": "permissions_update",
                                "permissions": peer_state.host_perms,
                                "displays": displays,
                            })
                            .to_string();
                            pending_replies.push_back(perms_msg);
                            if let Some(snap) = initial_control_snap.take() {
                                let ctrl_msg = control_state_to_web_json(&snap);
                                pending_replies.push_back(ctrl_msg);
                            }
                            for past in initial_chat_replay.drain(..) {
                                pending_replies.push_back(
                                    serde_json::json!({
                                        "type": "chat",
                                        "message_id": past.message_id,
                                        "sender": past.sender_name,
                                        "from_host": past.from_host,
                                        "text": past.text,
                                        "timestamp_unix": past.timestamp_unix,
                                    })
                                    .to_string(),
                                );
                            }
                        }
                    }
                    Event::ChannelData(cd) => {
                        if let Ok(text) = std::str::from_utf8(&cd.data) {
                            let replies =
                                handle_web_control_json_async(&gw, &mut peer_state, text).await;
                            // Control responses must take priority over bulk download chunks.
                            // Bound outstanding work if the peer stops consuming the channel.
                            if pending_replies.len() + replies.len() > 128 {
                                warn!("WebRTC control response queue stalled");
                                return;
                            }
                            pending_replies.extend(replies);
                        }
                    }
                    Event::MediaData(md) => {
                        // Browser uplink Opus microphone audio -> Host-wide `SharedVirtualMicMixer`
                        // (with Opus In-Band FEC/PLC concealment on non-contiguous RTP packets!)
                        if md.params.spec().codec == Codec::Opus
                            && !peer_state.effective_view_only()
                            && gw.current_settings().virtual_mic_enabled
                            && let Some(audio_backend) = &gw.audio
                            && let Some(dec) = &mut mic_decoder
                        {
                            let mixer = gw.active_vmic_mixer();
                            if !md.contiguous {
                                if let Ok(fec_pcm) = dec.decode_fec_f32(&md.data, 960)
                                    && !fec_pcm.is_empty()
                                {
                                    mixer.push_session_pcm(vmic_source_id, &fec_pcm, audio_backend);
                                } else if let Ok(plc_pcm) = dec.decode_plc_f32(960)
                                    && !plc_pcm.is_empty()
                                {
                                    mixer.push_session_pcm(vmic_source_id, &plc_pcm, audio_backend);
                                }
                            }
                            if let Ok(pcm) = dec.decode_f32(&md.data, 2880)
                                && !pcm.is_empty()
                            {
                                mixer.push_session_pcm(vmic_source_id, &pcm, audio_backend);
                            }
                        } else if md.params.spec().codec == Codec::H264
                            && !peer_state.effective_view_only()
                            && peer_state.camera_active
                            && gw.owns_virtual_camera(peer_state.admin_session_id)
                            && gw.current_settings().virtual_camera_enabled
                        {
                            // Browser uplink H.264 video track -> Host PipeWire virtual camera
                            let vcam = gw.virtual_camera.read().unwrap().clone();
                            let pts_us = md.time.numer().saturating_mul(1_000_000) / 90_000;
                            let _ = vcam.push_encoded_packet(VideoCodec::H264, &md.data, pts_us);
                        }
                    }
                    Event::Closed => {
                        info!("WebRTC browser peer closed");
                        return;
                    }
                    _ => {}
                },
                Err(e) => {
                    warn!(error = %e, "str0m poll_output error");
                    return;
                }
            }
        };

        if !rtc.is_alive() {
            return;
        }

        // str0m can return Ok(false) when SCTP is full. Retry the same data
        // after poll_output drains the queue, without advancing any file offset.
        let mut pumped_download = false;
        if let Some(cid) = control_cid
            && let Some(mut ch) = rtc.channel(cid)
        {
            if let Err(e) = flush_web_replies(&mut pending_replies, |bytes| ch.write(false, bytes))
            {
                warn!(error = %e, "WebRTC control channel write failed");
                return;
            }
            if pending_replies.is_empty() && !peer_state.pending_downloads.is_empty() {
                let settings = gw.current_settings();
                if !settings.file_transfer_enabled
                    || !settings.file_browser_enabled
                    || !peer_state.can_transfer()
                {
                    for dl in peer_state.pending_downloads.drain(..) {
                        pending_replies.push_back(
                            dl.error("file transfer permission revoked by host during download"),
                        );
                    }
                } else {
                    for _ in 0..2 {
                        let Some(dl) = peer_state.pending_downloads.front_mut() else {
                            break;
                        };
                        match dl.pump(&mut chunk_scratch, |data| {
                            ch.write(false, data).map_err(|e| e.to_string())
                        }) {
                            Ok(DownloadStep::Blocked) => break,
                            Ok(DownloadStep::Sent) => pumped_download = true,
                            Ok(DownloadStep::Done) => {
                                pumped_download = true;
                                peer_state.pending_downloads.pop_front();
                            }
                            Err(error) => {
                                pending_replies.push_back(dl.error(&error));
                                peer_state.pending_downloads.pop_front();
                                break;
                            }
                        }
                    }
                }
            }
        }

        let max_sleep = if pumped_download
            || !peer_state.pending_downloads.is_empty()
            || !pending_replies.is_empty()
        {
            Duration::from_millis(3)
        } else {
            Duration::from_millis(100)
        };
        let sleep_dur = next_timeout
            .saturating_duration_since(Instant::now())
            .min(max_sleep);

        tokio::select! {
            _ = peer_shutdown_rx.changed() => {
                info!("WebRTC browser peer disconnected by Host");
                return;
            }
            _ = peer_kick_rx.changed() => {
                if *peer_kick_rx.borrow() {
                    info!("WebRTC browser peer kicked by Host security policy");
                    return;
                }
            }
            Ok(()) = permissions_rx.changed() => {
                let updated = *permissions_rx.borrow_and_update();
                if control_cid.is_some() {
                    peer_state.update_permissions(updated, &mut pending_replies);
                } else {
                    // ChannelOpen will advertise the latest snapshot.
                    peer_state.host_perms = updated;
                }
            }
            Some(arb_ev) = async {
                if let Some(ref mut rx) = arbiter_ev_rx {
                    rx.recv().await
                } else {
                    std::future::pending::<Option<crate::ControlArbiterEvent>>().await
                }
            } => {
                // Always handle `BecameObserver` resource teardown even if `control_cid` is not open!
                if matches!(arb_ev, crate::ControlArbiterEvent::BecameObserver) {
                    if peer_state.privacy_engaged {
                        let priv_be = gw.privacy.read().unwrap().clone();
                        let _ = tokio::task::spawn_blocking(move || priv_be.restore()).await;
                        peer_state.privacy_engaged = false;
                    }
                    if peer_state.camera_active {
                        peer_state.camera_active = false;
                        let should_stop_vcam = peer_state.admin_session_id.is_some_and(|sid| {
                            let admin_opt = gw
                                .admin_state
                                .read()
                                .unwrap()
                                .as_ref()
                                .and_then(Weak::upgrade);
                            admin_opt.is_some_and(|admin| {
                                admin
                                    .vcam_owner_session_id
                                    .compare_exchange(sid, 0, Ordering::AcqRel, Ordering::Acquire)
                                    .is_ok()
                            })
                        });
                        if should_stop_vcam {
                            let vcam = gw.virtual_camera.read().unwrap().clone();
                            let _ = tokio::task::spawn_blocking(move || vcam.stop()).await;
                        }
                    }
                    let mixer = gw.active_vmic_mixer();
                    let _ = tokio::task::spawn_blocking(move || {
                        mixer.remove_session(vmic_source_id);
                    })
                    .await;
                }
                if control_cid.is_some() {
                    let msg = match arb_ev {
                        crate::ControlArbiterEvent::StateChanged(snap) => {
                            Some(control_state_to_web_json(&snap))
                        }
                        crate::ControlArbiterEvent::HandoffRequested(req) => Some(
                            serde_json::json!({
                                "type": "handoff_request",
                                "request_id": req.request_id,
                                "requester_session_id": req.requester_session_id.to_string(),
                                "requester_name": req.requester_name,
                                "reason": req.reason,
                                "timeout_secs": req.timeout_secs,
                            })
                            .to_string(),
                        ),
                        crate::ControlArbiterEvent::HandoffResolved(res) => Some(
                            serde_json::json!({
                                "type": "handoff_result",
                                "request_id": res.request_id,
                                "approved": res.approved,
                                "new_controller_session_id": res.new_controller_session_id.to_string(),
                                "new_controller_name": res.new_controller_name,
                                "reason": res.reason,
                            })
                            .to_string(),
                        ),
                        crate::ControlArbiterEvent::BecameObserver
                        | crate::ControlArbiterEvent::BecameController => None,
                    };
                    if let Some(msg) = msg && pending_replies.len() < 128 {
                        pending_replies.push_back(msg);
                    }
                }
            }
            Some(admin_chat) = admin_chat_rx.recv() => {
                if control_cid.is_some() && pending_replies.len() < 128 {
                    let msg = serde_json::json!({
                        "type": "chat",
                        "message_id": admin_chat.message_id,
                        "sender": admin_chat.sender_name,
                        "from_host": admin_chat.from_host,
                        "text": admin_chat.text,
                        "timestamp_unix": admin_chat.timestamp_unix,
                    })
                    .to_string();
                    pending_replies.push_back(msg);
                }
            }
            _ = tokio::time::sleep(sleep_dur) => {
                let _ = rtc.handle_input(Input::Timeout(Instant::now()));
            }
            recv = udp.recv_from(&mut udp_buf) => {
                if let Ok((n, src)) = recv {
                    let dst = if udp_local.ip().is_unspecified() && src.is_ipv4() {
                        if src.ip().is_loopback() {
                            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), udp_local.port())
                        } else {
                            primary_non_loopback
                        }
                    } else {
                        udp_local
                    };
                    if let Ok(r) = Receive::new(Protocol::Udp, src, dst, &udp_buf[..n]) {
                        let _ = rtc.handle_input(Input::Receive(Instant::now(), r));
                    }
                }
            }
            vid = video_rx.recv() => {
                match vid {
                    Ok(pkt) => {
                        if rtc.is_connected()
                            && let Some(mid) = video_mid
                            && let Some(writer) = rtc.writer(mid)
                        {
                            let want_codec = match pkt.codec {
                                VideoCodec::Av1 => Codec::Av1,
                                VideoCodec::H264 => Codec::H264,
                                VideoCodec::Hevc => Codec::H265,
                            };
                            let pt_opt = writer
                                .payload_params()
                                .find(|p| p.spec().codec == want_codec)
                                .map(|p| p.pt());
                            if let Some(pt) = pt_opt {
                                let ts_90k = pkt.capture_ts_us.saturating_mul(90) / 1000;
                                let wire_payload = if pkt.codec == VideoCodec::Av1 {
                                    strip_leading_av1_temporal_delimiter(pkt.payload.as_ref())
                                } else {
                                    pkt.payload.as_ref()
                                };
                                let _ = writer.write(
                                    pt,
                                    Instant::now(),
                                    MediaTime::new(ts_90k, Frequency::NINETY_KHZ),
                                    wire_payload,
                                );
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        // Broadcast channel lagged: request an IDR throttled by peer role.
                        let is_ctrl = !peer_state.effective_view_only();
                        gw.request_keyframe_from_peer(is_ctrl);
                    }
                    Err(broadcast::error::RecvError::Closed) => {}
                }
            }
            aud = audio_rx.recv() => {
                if let Ok(chunk) = aud
                    && rtc.is_connected()
                    && let Some(mid) = audio_mid
                    && let Some(writer) = rtc.writer(mid)
                {
                    let pt_opt = writer
                        .payload_params()
                        .find(|p| p.spec().codec == Codec::Opus)
                        .map(|p| p.pt());
                    if let Some(pt) = pt_opt {
                        let _ = writer.write(
                            pt,
                            Instant::now(),
                            MediaTime::new(u64::from(chunk.timestamp_48k), Frequency::FORTY_EIGHT_KHZ),
                            chunk.opus.as_ref(),
                        );
                    }
                }
            }
            clip = clip_out_rx.recv() => {
                if let Ok(text) = clip {
                    let hset = gw.current_settings();
                    let max_clip_bytes = (hset.clipboard_max_mb.clamp(1, 256) as usize) * 1024 * 1024;
                    if hset.clipboard_enabled
                        && hset.clipboard_direction != "client_to_host"
                        && peer_state.host_perms.can_clipboard()
                        && text.len() <= max_clip_bytes
                        && let Some(cid) = control_cid
                        && let Some(mut ch) = rtc.channel(cid)
                    {
                        let msg = serde_json::json!({ "type": "clipboard", "text": text }).to_string();
                        let _ = ch.write(false, msg.as_bytes());
                    }
                }
            }
            clip_img = clip_img_rx.recv() => {
                if let Ok(png_b64) = clip_img {
                    let hset = gw.current_settings();
                    if hset.clipboard_enabled
                        && hset.clipboard_direction != "client_to_host"
                        && peer_state.host_perms.can_clipboard()
                        && let Some(cid) = control_cid
                        && let Some(mut ch) = rtc.channel(cid)
                    {
                        let msg = serde_json::json!({
                            "type": "clipboard_image",
                            "mime": "image/png",
                            "data_b64": png_b64,
                        })
                        .to_string();
                        let _ = ch.write(false, msg.as_bytes());
                    }
                }
            }
            chat_msg = chat_rx.recv() => {
                if let Ok(json_str) = chat_msg
                    && control_cid.is_some()
                    && pending_replies.len() < 128
                {
                    pending_replies.push_back(json_str);
                }
            }
            ann_msg = annotation_rx.recv() => {
                if let Ok(json_str) = ann_msg
                    && let Some(cid) = control_cid
                    && let Some(mut ch) = rtc.channel(cid)
                {
                    let _ = ch.write(false, json_str.as_bytes());
                }
            }
        }
    }
}

struct InlineStaticClipboardFetcher {
    data: Bytes,
}

#[async_trait::async_trait]
impl ClipboardLazyFetcher for InlineStaticClipboardFetcher {
    async fn fetch_mime(&self, _offer_id: u64, _mime_type: &str) -> Result<Bytes, HostError> {
        Ok(self.data.clone())
    }
}

struct PendingWebDownload {
    request_id: u64,
    filename: String,
    total_bytes: u64,
    sha256_hex: String,
    offset: u64,
    started: bool,
    pending_chunk: Option<(String, u64)>,
    file: std::fs::File,
}

#[derive(Debug, PartialEq, Eq)]
enum DownloadStep {
    Blocked,
    Sent,
    Done,
}

impl PendingWebDownload {
    fn error(&self, error: &str) -> String {
        serde_json::json!({
            "type": "file_browser_response", "op": "download", "request_id": self.request_id,
            "ok": false, "error": error,
        })
        .to_string()
    }

    fn pump(
        &mut self,
        buf: &mut [u8],
        mut send: impl FnMut(&[u8]) -> Result<bool, String>,
    ) -> Result<DownloadStep, String> {
        if !self.started {
            let start = serde_json::json!({
                "type": "file_download_start", "request_id": self.request_id,
                "filename": self.filename, "total_bytes": self.total_bytes, "sha256_hex": self.sha256_hex,
            }).to_string();
            if !send(start.as_bytes())? {
                return Ok(DownloadStep::Blocked);
            }
            self.started = true;
        }
        let (message, end) = if let Some(chunk) = self.pending_chunk.take() {
            chunk
        } else {
            let n = self
                .file
                .read(buf)
                .map_err(|e| format!("read file failed: {e}"))?;
            let end = self.offset + n as u64;
            if (n == 0 && end < self.total_bytes) || end > self.total_bytes {
                return Err("source file size changed".into());
            }
            let message = serde_json::json!({
                "type": "file_download_chunk", "request_id": self.request_id, "offset": self.offset,
                "is_last": end == self.total_bytes, "data_b64": encode_base64(&buf[..n]),
            })
            .to_string();
            (message, end)
        };
        if !send(message.as_bytes())? {
            self.pending_chunk = Some((message, end));
            return Ok(DownloadStep::Blocked);
        }
        self.offset = end;
        Ok(if end == self.total_bytes {
            DownloadStep::Done
        } else {
            DownloadStep::Sent
        })
    }
}

struct WebPeerState {
    view_only: bool,
    host_perms: SessionPermissions,
    peer_ip: Option<IpAddr>,
    client_name: String,
    admin_session_id: Option<u64>,
    standalone_input: Option<(Arc<crate::ControlArbiter>, u64)>,
    active_display_id: u32,
    privacy_engaged: bool,
    gamepad_seq: [u64; 4],
    camera_active: bool,
    camera_width: u32,
    camera_height: u32,
    incoming_files: HashMap<u64, Arc<Mutex<IncomingFileReceiver>>>,
    pending_downloads: VecDeque<PendingWebDownload>,
    chat_history: Option<Arc<Mutex<VecDeque<ChatLogEntry>>>>,
    on_drop_gw: Option<Arc<Str0mWebRtcGateway>>,
    task_sem: WebPeerTaskSem,
}

struct WebPeerTaskSem(Arc<tokio::sync::Semaphore>);

impl Default for WebPeerTaskSem {
    fn default() -> Self {
        Self(Arc::new(tokio::sync::Semaphore::new(2)))
    }
}

fn flush_web_replies<E>(
    replies: &mut VecDeque<String>,
    mut send: impl FnMut(&[u8]) -> Result<bool, E>,
) -> Result<(), E> {
    while let Some(msg) = replies.front() {
        if !send(msg.as_bytes())? {
            break;
        }
        replies.pop_front();
    }
    Ok(())
}

impl WebPeerState {
    fn input_session(
        &mut self,
        gw: &Str0mWebRtcGateway,
    ) -> Option<(Arc<crate::ControlArbiter>, u64)> {
        if let Some(sid) = self.admin_session_id {
            let admin = gw.admin_state.read().unwrap().as_ref()?.upgrade()?;
            return Some((admin.control_arbiter.clone(), sid));
        }
        // Standalone gateways have no admin registry. Keep their existing
        // simultaneous control semantics, with one hold table per gateway.
        let session = self.standalone_input.get_or_insert_with(|| {
            let arbiter = gw.fallback_arbiter.get_or_init(|| {
                let arbiter = crate::ControlArbiter::new(gw.input.clone());
                arbiter.set_shared_control_mode(true, false);
                Arc::new(arbiter)
            });
            let id = gw.next_peer_id.fetch_add(1, Ordering::Relaxed);
            let (tx, _) = watch::channel(self.host_perms);
            arbiter.register(
                id,
                self.client_name.clone(),
                self.host_perms,
                true,
                tx,
                false,
            );
            (arbiter.clone(), id)
        });
        Some(session.clone())
    }

    fn update_permissions(
        &mut self,
        permissions: SessionPermissions,
        replies: &mut VecDeque<String>,
    ) {
        if let Some((arbiter, id)) = &self.standalone_input {
            arbiter.update_base_permissions(*id, permissions, false, false);
        }
        self.host_perms = permissions;
        replies.push_back(
            serde_json::json!({
                "type": "permissions_update", "permissions": permissions,
            })
            .to_string(),
        );
        if !permissions.can_file_transfer() {
            replies.extend(self.withdraw_transfers());
        }
    }

    fn withdraw_transfers(&mut self) -> Vec<String> {
        let mut replies = Vec::new();
        for (id, receiver) in self.incoming_files.drain() {
            receiver.lock().unwrap().discard_part();
            replies.push(
                serde_json::json!({
                    "type": "file_complete", "transfer_id": id, "ok": false,
                    "detail": "file transfer permission revoked by host during upload",
                })
                .to_string(),
            );
        }
        for dl in self.pending_downloads.drain(..) {
            replies.push(dl.error("file transfer permission revoked by host during download"));
        }
        replies
    }

    fn can_transfer(&self) -> bool {
        !self.view_only && self.host_perms.can_file_transfer()
    }

    fn effective_view_only(&self) -> bool {
        self.view_only || self.host_perms.view_only
    }
}

fn control_state_to_web_json(snap: &crate::ControlStateSnapshot) -> String {
    let role = match snap.your_role {
        proto::ControlRole::Controller => "controller",
        proto::ControlRole::Observer => "observer",
        _ => "observer",
    };
    serde_json::json!({
        "type": "control_state",
        "controller_session_id": snap.controller_session_id.to_string(),
        "controller_name": snap.controller_name,
        "your_role": role,
        "connected_clients": snap.connected_clients,
        "observer_count": snap.observer_count,
        "handoff_available": snap.handoff_available,
        "pending_handoff_request_id": snap.pending_handoff_request_id,
        "pending_requester_name": snap.pending_requester_name,
    })
    .to_string()
}

impl Default for WebPeerState {
    fn default() -> Self {
        Self {
            view_only: false,
            host_perms: SessionPermissions::default(),
            peer_ip: None,
            client_name: "Web Browser".to_owned(),
            admin_session_id: None,
            standalone_input: None,
            active_display_id: 0,
            privacy_engaged: false,
            gamepad_seq: [0; 4],
            camera_active: false,
            camera_width: 1280,
            camera_height: 720,
            incoming_files: HashMap::new(),
            pending_downloads: VecDeque::new(),
            chat_history: None,
            on_drop_gw: None,
            task_sem: WebPeerTaskSem::default(),
        }
    }
}

impl Drop for WebPeerState {
    fn drop(&mut self) {
        if let Some((arbiter, id)) = self.standalone_input.take() {
            arbiter.unregister(id, false, false);
        }
        if let Some(gw) = &self.on_drop_gw {
            if self.camera_active {
                let owns_vcam = match (
                    self.admin_session_id,
                    gw.admin_state
                        .read()
                        .unwrap()
                        .as_ref()
                        .and_then(Weak::upgrade),
                ) {
                    (Some(sid), Some(admin)) => admin
                        .vcam_owner_session_id
                        .compare_exchange(sid, 0, Ordering::AcqRel, Ordering::Acquire)
                        .is_ok(),
                    _ => true,
                };
                if owns_vcam {
                    gw.virtual_camera.read().unwrap().stop();
                }
            }
            if self.privacy_engaged {
                gw.privacy.read().unwrap().restore();
            }
        }
    }
}

// Each message must fit both the negotiated DataChannel and str0m's send buffer.
// Only split responses for clients that explicitly reassemble them.
const WEB_DIRECTORY_PAGE_BYTES: usize = 48 * 1024;

fn web_directory_replies(
    request_id: u64,
    list: crate::FileBrowserListResult,
    accept_pages: bool,
) -> Vec<String> {
    let mut pages = Vec::new();
    let mut remaining = list.entries.as_slice();
    loop {
        let mut count = remaining.len();
        loop {
            let page = serde_json::json!({
                "type": "file_browser_response", "op": "list", "request_id": request_id,
                "ok": true, "current_path": list.current_path, "root_label": list.root_label,
                "entries": &remaining[..count], "more": count < remaining.len(),
            })
            .to_string();
            if page.len() <= WEB_DIRECTORY_PAGE_BYTES && pages.len() < 64 {
                pages.push(page);
                remaining = &remaining[count..];
                break;
            }
            if !accept_pages || count <= 1 || pages.len() >= 64 {
                return vec![
                    serde_json::json!({
                        "type": "file_browser_response", "op": "list", "request_id": request_id,
                        "ok": false, "error": "directory listing too large for browser",
                    })
                    .to_string(),
                ];
            }
            count /= 2;
        }
        if remaining.is_empty() {
            return pages;
        }
    }
}

async fn handle_web_control_json_async(
    gw: &Arc<Str0mWebRtcGateway>,
    state: &mut WebPeerState,
    raw: &str,
) -> Vec<String> {
    let mut replies = Vec::new();
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return replies;
    };
    let Some(kind) = val.get("type").and_then(|v| v.as_str()) else {
        return replies;
    };
    let hset = gw.current_settings();
    match kind {
        "file_offer" => {
            let tid = val.get("transfer_id").and_then(|v| v.as_u64()).unwrap_or(0);
            if !hset.file_transfer_enabled
                || !state.host_perms.allow_file_transfer
                || state.effective_view_only()
            {
                replies.push(
                    serde_json::json!({
                        "type": "file_accept",
                        "transfer_id": tid,
                        "accepted": false,
                        "reason": if state.effective_view_only() {
                            "file upload blocked in view-only mode"
                        } else {
                            "file transfer disabled by host policy"
                        },
                    })
                    .to_string(),
                );
                return replies;
            }
            if state.incoming_files.contains_key(&tid) {
                replies.push(
                    serde_json::json!({
                        "type": "file_accept",
                        "transfer_id": tid,
                        "accepted": false,
                        "reason": "duplicate active transfer_id",
                    })
                    .to_string(),
                );
                return replies;
            }
            if state.incoming_files.len() >= MAX_CONCURRENT_INCOMING_FILES {
                replies.push(
                    serde_json::json!({
                        "type": "file_accept",
                        "transfer_id": tid,
                        "accepted": false,
                        "reason": "too many concurrent incoming files",
                    })
                    .to_string(),
                );
                return replies;
            }
            let filename = val
                .get("filename")
                .and_then(|v| v.as_str())
                .unwrap_or("unnamed.bin")
                .to_owned();
            let total_bytes = val.get("total_bytes").and_then(|v| v.as_u64()).unwrap_or(0);
            let Some(expected_sha) = val
                .get("sha256_hex")
                .and_then(|v| v.as_str())
                .and_then(parse_hex_32)
            else {
                replies.push(
                    serde_json::json!({
                        "type": "file_accept",
                        "transfer_id": tid,
                        "accepted": false,
                        "reason": "invalid or missing sha256_hex",
                    })
                    .to_string(),
                );
                return replies;
            };
            let save_dir = if gw.has_settings_provider() {
                PathBuf::from(&hset.file_save_dir)
            } else {
                gw.file_save_dir.read().unwrap().clone()
            };
            let raw_rel_dir = val
                .get("relative_dir")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned();
            let req_resume = val
                .get("resume_offset")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            let fb_enabled = hset.file_browser_enabled;
            let fb_root = hset.file_browser_root.clone();
            let save_dir_str = save_dir.to_string_lossy().into_owned();
            let max_bytes: u64 = u64::from(hset.file_max_mb.clamp(1, 16_384)) * 1024 * 1024;
            let created = tokio::task::spawn_blocking(move || {
                // Validate ALL upload subdirectories and filenames against root containment,
                // symlinks, AND sensitive-path denylist (H-2).
                let (base_dir, sub_rel_opt, safe_filename) = if let Some(browse_sub) =
                    raw_rel_dir.strip_prefix("@browse:")
                {
                    if !fb_enabled {
                        return Err("file browser disabled by host policy".to_owned());
                    }
                    let fb =
                        FileBrowserService::from_settings(fb_root.as_deref(), &save_dir_str, false);
                    fb.resolve_upload_target(browse_sub, &filename)?
                } else {
                    let fb = FileBrowserService::new(save_dir, false);
                    fb.resolve_upload_target(&raw_rel_dir, &filename)?
                };
                IncomingFileReceiver::create_resumable(
                    tid,
                    &base_dir,
                    sub_rel_opt.as_deref(),
                    &safe_filename,
                    total_bytes,
                    expected_sha,
                    max_bytes,
                    req_resume,
                )
            })
            .await
            .unwrap_or_else(|e| Err(format!("file offer task failed: {e}")));
            match created {
                Ok((recv, acc_off)) => {
                    state.incoming_files.insert(tid, Arc::new(Mutex::new(recv)));
                    replies.push(
                        serde_json::json!({
                            "type": "file_accept",
                            "transfer_id": tid,
                            "accepted": true,
                            "max_rate_mbps": hset.file_rate_limit_mbps.clamp(5, 100),
                            "accepted_resume_offset": acc_off,
                        })
                        .to_string(),
                    );
                }
                Err(e) => {
                    replies.push(
                        serde_json::json!({
                            "type": "file_accept",
                            "transfer_id": tid,
                            "accepted": false,
                            "reason": e,
                        })
                        .to_string(),
                    );
                }
            }
            replies
        }
        "file_browser_list"
        | "file_browser_mkdir"
        | "file_browser_delete"
        | "file_browser_download" => {
            let req_id = val.get("request_id").and_then(|v| v.as_u64()).unwrap_or(0);
            let op_name = match kind {
                "file_browser_list" => "list",
                "file_browser_mkdir" => "mkdir",
                "file_browser_delete" => "delete",
                "file_browser_download" => "download",
                _ => "unknown",
            };
            let rel_path = val
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned();
            if !hset.file_transfer_enabled || !hset.file_browser_enabled || !state.can_transfer() {
                replies.push(
                    serde_json::json!({
                        "type": "file_browser_response",
                        "op": op_name,
                        "request_id": req_id,
                        "ok": false,
                        "error": "remote file browser disabled by host policy",
                    })
                    .to_string(),
                );
                return replies;
            }
            let fallback_dir = if gw.has_settings_provider() {
                hset.file_save_dir.clone()
            } else {
                gw.file_save_dir
                    .read()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            };
            let svc = FileBrowserService::from_settings(
                hset.file_browser_root.as_deref(),
                &fallback_dir,
                hset.allow_file_browser_delete,
            );
            match kind {
                "file_browser_list" => {
                    let res = tokio::task::spawn_blocking(move || svc.list_dir(&rel_path))
                        .await
                        .unwrap_or_else(|e| Err(format!("task failed: {e}")));
                    match res {
                        Ok(list) => {
                            replies = web_directory_replies(
                                req_id,
                                list,
                                val["accept_pages"].as_bool() == Some(true),
                            )
                        }
                        Err(err) => replies.push(
                            serde_json::json!({
                                "type": "file_browser_response",
                                "op": op_name,
                                "request_id": req_id,
                                "ok": false,
                                "error": err,
                            })
                            .to_string(),
                        ),
                    }
                }
                "file_browser_mkdir" => {
                    if state.effective_view_only() {
                        replies.push(
                            serde_json::json!({
                                "type": "file_browser_response",
                                "op": op_name,
                                "request_id": req_id,
                                "ok": false,
                                "error": "mkdir blocked in view-only mode",
                            })
                            .to_string(),
                        );
                    } else {
                        let res = tokio::task::spawn_blocking(move || svc.mkdir(&rel_path))
                            .await
                            .unwrap_or_else(|e| Err(format!("task failed: {e}")));
                        match res {
                            Ok(created) => replies.push(
                                serde_json::json!({
                                    "type": "file_browser_response",
                                    "op": op_name,
                                    "request_id": req_id,
                                    "ok": true,
                                    "current_path": created,
                                })
                                .to_string(),
                            ),
                            Err(err) => replies.push(
                                serde_json::json!({
                                    "type": "file_browser_response",
                                    "op": op_name,
                                    "request_id": req_id,
                                    "ok": false,
                                    "error": err,
                                })
                                .to_string(),
                            ),
                        }
                    }
                }
                "file_browser_delete" => {
                    if state.effective_view_only() {
                        replies.push(
                            serde_json::json!({
                                "type": "file_browser_response",
                                "op": op_name,
                                "request_id": req_id,
                                "ok": false,
                                "error": "delete blocked in view-only mode",
                            })
                            .to_string(),
                        );
                    } else {
                        let audit_path = rel_path.clone();
                        let res = tokio::task::spawn_blocking(move || svc.delete_entry(&rel_path))
                            .await
                            .unwrap_or_else(|e| Err(format!("task failed: {e}")));
                        match res {
                            Ok(()) => {
                                if let Some(admin) = gw
                                    .admin_state
                                    .read()
                                    .unwrap()
                                    .as_ref()
                                    .and_then(Weak::upgrade)
                                {
                                    admin.audit_log.record(
                                        "file_browser_delete",
                                        &state.client_name,
                                        "webrtc-peer",
                                        state
                                            .peer_ip
                                            .map(|ip| ip.to_string())
                                            .unwrap_or_else(|| "webrtc".to_owned()),
                                        "WebRTC",
                                        format!("deleted {audit_path}"),
                                    );
                                }
                                replies.push(
                                    serde_json::json!({
                                        "type": "file_browser_response",
                                        "op": op_name,
                                        "request_id": req_id,
                                        "ok": true,
                                    })
                                    .to_string(),
                                );
                            }
                            Err(err) => replies.push(
                                serde_json::json!({
                                    "type": "file_browser_response",
                                    "op": op_name,
                                    "request_id": req_id,
                                    "ok": false,
                                    "error": err,
                                })
                                .to_string(),
                            ),
                        }
                    }
                }
                "file_browser_download" => {
                    // Stream single file up to 128 MiB progressively over paced SCTP loop (zero RAM spike / zero buffer overflow!)
                    const WEB_MAX_DOWNLOAD_BYTES: u64 = 128 * 1024 * 1024;
                    if state.pending_downloads.len() >= 4 {
                        replies.push(
                            serde_json::json!({
                                "type": "file_browser_response",
                                "op": op_name,
                                "request_id": req_id,
                                "ok": false,
                                "error": "too many concurrent browser downloads (max 4)",
                            })
                            .to_string(),
                        );
                        return replies;
                    }
                    let res = tokio::task::spawn_blocking(move || {
                        let items = svc.resolve_download_items(&rel_path)?;
                        if items.len() != 1 {
                            return Err("Web browser download supports single files (use native client for recursive folder download)".to_owned());
                        }
                        let (path, _, sz) = items.into_iter().next().unwrap();
                        if sz > WEB_MAX_DOWNLOAD_BYTES {
                            return Err(format!(
                                "file size {sz}B exceeds WebRTC browser download cap ({WEB_MAX_DOWNLOAD_BYTES}B)"
                            ));
                        }
                        let digest = sha256_file(&path).map_err(|e| format!("sha256 failed: {e}"))?;
                        let sha_hex: String =
                            digest.iter().map(|b| format!("{b:02x}")).collect();
                        let fname = path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("download.bin")
                            .to_owned();
                        let file = std::fs::File::open(&path)
                            .map_err(|e| format!("open file: {e}"))?;
                        Ok::<(String, u64, String, std::fs::File), String>((
                            fname, sz, sha_hex, file,
                        ))
                    })
                    .await
                    .unwrap_or_else(|e| Err(format!("download task failed: {e}")));
                    match res {
                        Ok((fname, sz, sha_hex, file)) => {
                            state.pending_downloads.push_back(PendingWebDownload {
                                request_id: req_id,
                                filename: fname,
                                total_bytes: sz,
                                sha256_hex: sha_hex,
                                offset: 0,
                                started: false,
                                pending_chunk: None,
                                file,
                            });
                        }
                        Err(err) => replies.push(
                            serde_json::json!({
                                "type": "file_browser_response",
                                "op": op_name,
                                "request_id": req_id,
                                "ok": false,
                                "error": err,
                            })
                            .to_string(),
                        ),
                    }
                }
                _ => {}
            }
            replies
        }
        "file_download_cancel" => {
            let req_id = val.get("request_id").and_then(|v| v.as_u64()).unwrap_or(0);
            state.pending_downloads.retain(|d| d.request_id != req_id);
            replies
        }
        "file_chunk" => {
            let tid = val.get("transfer_id").and_then(|v| v.as_u64()).unwrap_or(0);
            if !hset.file_transfer_enabled || !state.can_transfer() {
                if let Some(recv_arc) = state.incoming_files.remove(&tid) {
                    recv_arc.lock().unwrap().discard_part();
                    replies.push(
                        serde_json::json!({
                            "type": "file_complete",
                            "transfer_id": tid,
                            "ok": false,
                            "detail": "file transfer permission revoked by host during upload",
                        })
                        .to_string(),
                    );
                }
                return replies;
            }
            let offset = val.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);
            let is_last = val
                .get("is_last")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if let Some(b64) = val.get("data_b64").and_then(|v| v.as_str())
                && b64.len() <= 350_000
                && let Some(bytes) = decode_base64(b64)
                && let Some(recv_arc) = state.incoming_files.get(&tid).cloned()
            {
                let write_res = tokio::task::spawn_blocking(move || {
                    recv_arc.lock().unwrap().write_chunk(offset, &bytes)
                })
                .await
                .unwrap_or_else(|e| Err(format!("file chunk task failed: {e}")));
                if let Err(e) = write_res {
                    if let Some(failed_arc) = state.incoming_files.remove(&tid) {
                        failed_arc.lock().unwrap().discard_part();
                    }
                    replies.push(
                        serde_json::json!({
                            "type": "file_complete",
                            "transfer_id": tid,
                            "ok": false,
                            "detail": e,
                        })
                        .to_string(),
                    );
                } else if is_last && let Some(fin_arc) = state.incoming_files.remove(&tid) {
                    let fin_res = tokio::task::spawn_blocking(move || {
                        let recv = Arc::try_unwrap(fin_arc)
                            .map_err(|_| "file receiver still in use".to_owned())?
                            .into_inner()
                            .map_err(|_| "file receiver lock poisoned".to_owned())?;
                        recv.finish()
                    })
                    .await
                    .unwrap_or_else(|e| Err(format!("file finish task failed: {e}")));
                    match fin_res {
                        Ok(final_path) => {
                            replies.push(
                                serde_json::json!({
                                    "type": "file_complete",
                                    "transfer_id": tid,
                                    "ok": true,
                                    "saved_path": final_path.to_string_lossy(),
                                })
                                .to_string(),
                            );
                        }
                        Err(e) => {
                            replies.push(
                                serde_json::json!({
                                    "type": "file_complete",
                                    "transfer_id": tid,
                                    "ok": false,
                                    "detail": e,
                                })
                                .to_string(),
                            );
                        }
                    }
                }
            }
            replies
        }
        "remote_power" => {
            let allow = hset.allow_remote_power && state.host_perms.can_remote_power();
            let act_str = val.get("action").and_then(|v| v.as_str()).unwrap_or("");
            let dry_run = val
                .get("dry_run")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let action = match act_str {
                "lock" => proto::RemotePowerAction::Lock,
                "sleep" => proto::RemotePowerAction::Sleep,
                "restart" => proto::RemotePowerAction::Restart,
                "shutdown" => proto::RemotePowerAction::Shutdown,
                _ => proto::RemotePowerAction::Unspecified,
            };
            let (accepted, message) = if !allow {
                (
                    false,
                    "remote power actions disabled by host policy".to_owned(),
                )
            } else {
                tokio::task::spawn_blocking(move || execute_remote_power_action(action, dry_run))
                    .await
                    .unwrap_or_else(|e| (false, format!("power task failed: {e}")))
            };
            if let Some(admin) = gw
                .admin_state
                .read()
                .unwrap()
                .as_ref()
                .and_then(Weak::upgrade)
            {
                admin.audit_log.record(
                    "power_action",
                    &state.client_name,
                    "webrtc-peer",
                    state
                        .peer_ip
                        .map(|ip| ip.to_string())
                        .unwrap_or_else(|| "webrtc".to_owned()),
                    "WebRTC",
                    format!("{action:?} dry_run={dry_run} => {message}"),
                );
                if accepted
                    && !dry_run
                    && matches!(
                        action,
                        proto::RemotePowerAction::Shutdown
                            | proto::RemotePowerAction::Restart
                            | proto::RemotePowerAction::Sleep
                    )
                {
                    admin
                        .shutdown_kind
                        .store(crate::HostShutdownKind::OsPowerOff as u8, Ordering::Release);
                    let _ = admin.shutdown_tx.send(true);
                }
            }
            replies.push(
                serde_json::json!({
                    "type": "remote_power_result",
                    "accepted": accepted,
                    "message": message,
                })
                .to_string(),
            );
            replies
        }
        _ => handle_web_control_json(gw, state, raw),
    }
}

fn handle_web_control_json(
    gw: &Arc<Str0mWebRtcGateway>,
    state: &mut WebPeerState,
    raw: &str,
) -> Vec<String> {
    let mut replies = Vec::new();
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return replies;
    };
    let Some(kind) = val.get("type").and_then(|v| v.as_str()) else {
        return replies;
    };
    let hset = gw.current_settings();
    let input_allowed = !state.effective_view_only()
        && hset.allow_keyboard_mouse
        && state.host_perms.allow_keyboard_mouse;
    match kind {
        "view_only" => {
            state.view_only = val
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if state.view_only {
                if (state.admin_session_id.is_some() || state.standalone_input.is_some())
                    && let Some((arbiter, id)) = state.input_session(gw)
                {
                    arbiter.release_held_inputs(id);
                    arbiter.release_pads(id);
                }
                replies.extend(state.withdraw_transfers());
            }
        }
        "mouse_rel" if input_allowed => {
            if state
                .input_session(gw)
                .is_some_and(|(arbiter, id)| arbiter.is_controller(id))
            {
                let dx = val.get("dx").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                let dy = val.get("dy").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                if dx.is_finite() && dy.is_finite() {
                    let _ = gw.input.move_mouse_relative(dx, dy);
                }
            }
        }
        "mouse_abs" if input_allowed => {
            if state
                .input_session(gw)
                .is_some_and(|(arbiter, id)| arbiter.is_controller(id))
            {
                let x = val.get("x").and_then(|v| v.as_f64()).unwrap_or(0.5) as f32;
                let y = val.get("y").and_then(|v| v.as_f64()).unwrap_or(0.5) as f32;
                let disp = val
                    .get("display_id")
                    .and_then(|v| v.as_u64())
                    .map(|v| v as u32)
                    .unwrap_or(state.active_display_id);
                if x.is_finite() && y.is_finite() {
                    let _ = gw.input.move_mouse_absolute(x, y, disp);
                }
            }
        }
        "mouse_btn" if input_allowed => {
            let btn = match val.get("button").and_then(|v| v.as_u64()).unwrap_or(1) {
                2 => MouseButton::Middle,
                3 => MouseButton::Right,
                4 => MouseButton::SideBack,
                5 => MouseButton::SideForward,
                _ => MouseButton::Left,
            };
            let pressed = val
                .get("pressed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if let Some((arbiter, id)) = state.input_session(gw) {
                arbiter.inject_mouse_button(id, btn, pressed);
            }
        }
        "mouse_scroll" if input_allowed => {
            if state
                .input_session(gw)
                .is_some_and(|(arbiter, id)| arbiter.is_controller(id))
            {
                let dx = val.get("dx").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                let dy = val.get("dy").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                if dx.is_finite() && dy.is_finite() {
                    let _ = gw.input.mouse_scroll(dx, dy);
                }
            }
        }
        "key" if input_allowed => {
            if let Some(code) = val.get("code").and_then(|v| v.as_str())
                && let Some(hid) = dom_code_to_hid_usage(code)
            {
                let pressed = val
                    .get("pressed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if let Some((arbiter, id)) = state.input_session(gw) {
                    arbiter.inject_key(id, hid, pressed);
                }
            }
        }
        "special_key" if input_allowed => {
            let action = match val.get("action").and_then(|v| v.as_str()) {
                Some("ctrl_alt_del") => proto::SpecialKeyAction::CtrlAltDel,
                Some("alt_f4") => proto::SpecialKeyAction::AltF4,
                Some("win_key") => proto::SpecialKeyAction::WinSuper,
                Some("esc") => proto::SpecialKeyAction::Esc,
                _ => return replies,
            };
            if let Some((arbiter, id)) = state.input_session(gw) {
                arbiter.inject_special_key(id, action);
            }
        }
        "asr_text" if input_allowed => {
            if let Some(text) = val.get("text").and_then(|v| v.as_str())
                && !text.is_empty()
                && text.len() <= 4096
                && state
                    .input_session(gw)
                    .is_some_and(|(arbiter, id)| arbiter.is_controller(id))
            {
                let _ = gw.input.inject_utf8_text(text);
            }
        }
        "reconfigure" if !state.effective_view_only() => {
            let width = val.get("width").and_then(|v| v.as_u64()).map(|v| v as u32);
            let height = val.get("height").and_then(|v| v.as_u64()).map(|v| v as u32);
            let fps = val.get("fps").and_then(|v| v.as_u64()).map(|v| v as u32);
            let max_br = hset.max_bitrate_kbps.clamp(1_000, 200_000);
            let bitrate_kbps = val
                .get("bitrate_kbps")
                .and_then(|v| v.as_u64())
                .map(|v| (v as u32).clamp(1_000, max_br));
            gw.reconfigure_standalone_media(width, height, fps, bitrate_kbps);
        }
        "switch_display" if !state.effective_view_only() => {
            let display_id = val.get("display_id").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            state.active_display_id = display_id;
            if let Ok(permit) = state.task_sem.0.clone().try_acquire_owned() {
                let gw_c = Arc::clone(gw);
                tokio::task::spawn_blocking(move || {
                    let _permit = permit;
                    gw_c.switch_standalone_display(display_id);
                    gw_c.request_keyframe_from_peer(true);
                });
            }
            replies.push(
                serde_json::json!({
                    "type": "display_switched",
                    "display_id": display_id,
                })
                .to_string(),
            );
        }
        "gamepad_state" | "gamepad_detach" => {
            let Some(slot) = val.get("slot").and_then(|v| v.as_u64()).filter(|v| *v < 4) else {
                return replies;
            };
            let slot = slot as u8;
            // Reliable unplug and fast snapshots can arrive in either order.
            // Older peers without sequence numbers retain legacy ordering.
            let last = &mut state.gamepad_seq[slot as usize];
            if let Some(seq) = val.get("seq").and_then(|v| v.as_u64()) {
                if seq <= *last {
                    return replies;
                }
                *last = seq;
            } else if *last != 0 {
                return replies;
            }
            if kind == "gamepad_detach" {
                if let Some((arbiter, id)) = state.input_session(gw) {
                    arbiter.detach_pad(id, slot);
                }
            } else if !state.effective_view_only()
                && hset.allow_gamepad
                && state.host_perms.allow_gamepad
                && let Some(gp) = gw.gamepad.read().unwrap().clone()
                && gp.is_supported()
                && let Some((arbiter, id)) = state.input_session(gw)
            {
                let kind = if hset.gamepad_emulation == "dualsense" {
                    GamepadKind::DualSense
                } else {
                    GamepadKind::Xbox360
                };
                if arbiter.attach_pad(id, slot, kind, &gp).is_err() {
                    return replies;
                }
                let gp_state = GamepadState {
                    buttons: val.get("buttons").and_then(|v| v.as_u64()).unwrap_or(0) as u32,
                    left_trigger: val
                        .get("lt")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0)
                        .min(65535) as u16,
                    right_trigger: val
                        .get("rt")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0)
                        .min(65535) as u16,
                    left_stick_x: val
                        .get("lx")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0)
                        .clamp(-32768, 32767) as i16,
                    left_stick_y: val
                        .get("ly")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0)
                        .clamp(-32768, 32767) as i16,
                    right_stick_x: val
                        .get("rx")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0)
                        .clamp(-32768, 32767) as i16,
                    right_stick_y: val
                        .get("ry")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0)
                        .clamp(-32768, 32767) as i16,
                    ..GamepadState::default()
                };
                arbiter.update_pad(id, slot, |s| *s = gp_state);
            }
        }
        "privacy_mode" => {
            let want_black = val
                .get("black_screen")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let want_lock = val
                .get("lock_physical_input")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let privacy = gw.privacy.read().unwrap().clone();
            let supported = privacy.is_supported();
            let (black, lock, detail) =
                if state.effective_view_only() || !state.host_perms.allow_keyboard_mouse {
                    (
                        state.privacy_engaged,
                        false,
                        "privacy mode blocked in view-only mode".to_owned(),
                    )
                } else if !want_black {
                    privacy.restore();
                    state.privacy_engaged = false;
                    (false, false, "restored".to_owned())
                } else if !supported {
                    (
                        false,
                        false,
                        "privacy mode unsupported on this host".to_owned(),
                    )
                } else {
                    let eff_lock = want_lock && hset.privacy_lock_physical_input;
                    match privacy.set_privacy_mode(true, eff_lock) {
                        Ok(d) => {
                            state.privacy_engaged = true;
                            (true, eff_lock, d)
                        }
                        Err(e) => (state.privacy_engaged, false, format!("failed: {e}")),
                    }
                };
            replies.push(
                serde_json::json!({
                    "type": "privacy_mode_status",
                    "black_screen": black,
                    "lock_physical_input": lock,
                    "supported": supported,
                    "detail": detail,
                })
                .to_string(),
            );
        }
        "control_handoff_request" => {
            let reason = val
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned();
            if let Some(sid) = state.admin_session_id
                && let Some(admin) = gw
                    .admin_state
                    .read()
                    .unwrap()
                    .as_ref()
                    .and_then(Weak::upgrade)
            {
                let allow_handoff = admin.settings.read().unwrap().allow_control_handoff;
                let _ = admin
                    .control_arbiter
                    .request_handoff(sid, reason, allow_handoff);
            }
        }
        "control_handoff_decision" => {
            let request_id = val.get("request_id").and_then(|v| v.as_u64()).unwrap_or(0);
            let approve = val
                .get("approve")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let reason = val
                .get("reason")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_owned();
            if let Some(sid) = state.admin_session_id
                && let Some(admin) = gw
                    .admin_state
                    .read()
                    .unwrap()
                    .as_ref()
                    .and_then(Weak::upgrade)
            {
                let allow_handoff = admin.settings.read().unwrap().allow_control_handoff;
                let _ = admin.control_arbiter.respond_handoff(
                    sid,
                    request_id,
                    approve,
                    reason,
                    allow_handoff,
                );
            }
        }
        "control_release" => {
            if let Some(sid) = state.admin_session_id
                && let Some(admin) = gw
                    .admin_state
                    .read()
                    .unwrap()
                    .as_ref()
                    .and_then(Weak::upgrade)
            {
                let allow_handoff = admin.settings.read().unwrap().allow_control_handoff;
                let _ = admin.control_arbiter.release_control(sid, allow_handoff);
            }
        }
        "chat" => {
            if let Some(text) = val.get("text").and_then(|v| v.as_str()) {
                if let Some(admin) = gw
                    .admin_state
                    .read()
                    .unwrap()
                    .as_ref()
                    .and_then(Weak::upgrade)
                {
                    let sid = state.admin_session_id.unwrap_or(0);
                    let _ = admin.submit_peer_room_chat(sid, state.client_name.clone(), text);
                } else if let Some(clean) = crate::admin_http::sanitize_room_chat_text(text) {
                    let ts = unix_now_secs();
                    let msg_id = (ts << 16) ^ u64::from(rand::random::<u16>());
                    let entry = ChatLogEntry {
                        message_id: msg_id,
                        sender_name: state.client_name.clone(),
                        sender_session_id: state.admin_session_id.map(|s| s.to_string()),
                        from_host: false,
                        text: clean.clone(),
                        timestamp_unix: ts,
                    };
                    if let Some(hist_arc) = &state.chat_history {
                        let mut hist = hist_arc.lock().unwrap();
                        if hist.len() >= 64 {
                            hist.pop_front();
                        }
                        hist.push_back(entry);
                    }
                    let msg = serde_json::json!({
                        "type": "chat",
                        "message_id": msg_id,
                        "sender": state.client_name,
                        "from_host": false,
                        "text": clean,
                        "timestamp_unix": ts,
                    })
                    .to_string();
                    let _ = gw.chat_tx.send(msg);
                }
            }
        }
        "annotation" if !state.effective_view_only() => {
            if raw.len() <= 32 * 1024 {
                let action_str = match val.get("action").and_then(|v| v.as_str()) {
                    Some("laser") => "laser",
                    Some("undo") => "undo",
                    Some("clear") => "clear",
                    _ => "stroke",
                };
                let stroke_id = val.get("stroke_id").and_then(|v| v.as_u64()).unwrap_or(0);
                let display_id = val.get("display_id").and_then(|v| v.as_u64()).unwrap_or(0);
                let color_argb = val
                    .get("color_argb")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0xFFEF4444) as u32;
                let stroke_width = val
                    .get("stroke_width")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(4.0)
                    .clamp(0.5, 40.0);
                let pts: Vec<[f64; 2]> = val
                    .get("points")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .take(512)
                            .filter_map(|p| {
                                let pair = p.as_array()?;
                                let x = pair.first()?.as_f64()?.clamp(0.0, 1.0);
                                let y = pair.get(1)?.as_f64()?.clamp(0.0, 1.0);
                                Some([x, y])
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let sanitized = serde_json::json!({
                    "type": "annotation",
                    "stroke_id": stroke_id,
                    "action": action_str,
                    "display_id": display_id,
                    "color_argb": color_argb,
                    "stroke_width": stroke_width,
                    "points": pts,
                    "from_host": false,
                })
                .to_string();
                let _ = gw.annotation_tx.send(sanitized);
            }
        }
        "camera_config" => {
            let enabled = val
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if enabled && (!hset.virtual_camera_enabled || state.effective_view_only()) {
                state.camera_active = false;
                replies.push(
                    serde_json::json!({
                        "type": "camera_status",
                        "active": false,
                        "error": if state.effective_view_only() {
                            "virtual camera blocked in view-only mode"
                        } else {
                            "virtual camera disabled by host policy"
                        },
                    })
                    .to_string(),
                );
                return replies;
            }
            let width = (val
                .get("width")
                .and_then(|v| v.as_u64())
                .unwrap_or(1280)
                .clamp(160, 1920) as u32)
                & !1;
            let height = (val
                .get("height")
                .and_then(|v| v.as_u64())
                .unwrap_or(720)
                .clamp(120, 1080) as u32)
                & !1;
            let fps = val
                .get("fps")
                .and_then(|v| v.as_u64())
                .unwrap_or(30)
                .clamp(5, 60) as u32;
            let vcam = gw.virtual_camera.read().unwrap().clone();
            if enabled {
                if let Some(sid) = state.admin_session_id
                    && let Some(admin) = gw
                        .admin_state
                        .read()
                        .unwrap()
                        .as_ref()
                        .and_then(Weak::upgrade)
                    && !admin.try_claim_vcam(sid)
                {
                    replies.push(
                        serde_json::json!({
                            "type": "camera_status",
                            "active": false,
                            "error": "virtual camera is currently in use by another session",
                        })
                        .to_string(),
                    );
                    return replies;
                }
                state.camera_width = width;
                state.camera_height = height;
                match vcam.start(width, height, fps) {
                    Ok(()) => {
                        state.camera_active = true;
                        replies.push(
                            serde_json::json!({
                                "type": "camera_status",
                                "active": true,
                                "width": width,
                                "height": height,
                                "fps": fps,
                            })
                            .to_string(),
                        );
                    }
                    Err(e) => {
                        state.camera_active = false;
                        if let Some(sid) = state.admin_session_id
                            && let Some(admin) = gw
                                .admin_state
                                .read()
                                .unwrap()
                                .as_ref()
                                .and_then(Weak::upgrade)
                        {
                            let _ = admin.vcam_owner_session_id.compare_exchange(
                                sid,
                                0,
                                Ordering::AcqRel,
                                Ordering::Acquire,
                            );
                        }
                        replies.push(
                            serde_json::json!({
                                "type": "camera_status",
                                "active": false,
                                "error": e.to_string(),
                            })
                            .to_string(),
                        );
                    }
                }
            } else {
                // Only stop the shared virtual camera if this session actually owns it and is not
                // a view-only observer (H-3).
                if !state.effective_view_only() && state.camera_active {
                    let owns_vcam = match (
                        state.admin_session_id,
                        gw.admin_state
                            .read()
                            .unwrap()
                            .as_ref()
                            .and_then(Weak::upgrade),
                    ) {
                        (Some(sid), Some(admin)) => admin
                            .vcam_owner_session_id
                            .compare_exchange(sid, 0, Ordering::AcqRel, Ordering::Acquire)
                            .is_ok(),
                        _ => true,
                    };
                    if owns_vcam {
                        vcam.stop();
                    }
                    state.camera_active = false;
                }
                replies.push(
                    serde_json::json!({
                        "type": "camera_status",
                        "active": false,
                    })
                    .to_string(),
                );
            }
        }
        "camera_frame"
            if state.camera_active
                && gw.owns_virtual_camera(state.admin_session_id)
                && hset.virtual_camera_enabled
                && !state.effective_view_only() =>
        {
            if let Some(b64) = val.get("data_b64").and_then(|v| v.as_str())
                && b64.len() <= 17_000_000
                && let Some(raw_bytes) = decode_base64(b64)
            {
                let raw_w = val
                    .get("width")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(u64::from(state.camera_width));
                let raw_h = val
                    .get("height")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(u64::from(state.camera_height));
                // Strictly clamp camera dimensions to even 16..=3840 x 16..=2160 with checked_mul (fixes C-3).
                if !(16..=3840).contains(&raw_w)
                    || !(16..=2160).contains(&raw_h)
                    || (raw_w & 1) != 0
                    || (raw_h & 1) != 0
                {
                    return replies;
                }
                let width = raw_w as u32;
                let height = raw_h as u32;
                let fmt = val.get("format").and_then(|v| v.as_str()).unwrap_or("i420");
                let pts_us = val.get("pts_us").and_then(|v| v.as_u64()).unwrap_or(0);
                let vcam = gw.virtual_camera.read().unwrap().clone();
                if fmt == "h264" {
                    let _ = vcam.push_encoded_packet(VideoCodec::H264, &raw_bytes, pts_us);
                } else if let Some(y_len) = (width as usize).checked_mul(height as usize)
                    && let Some(uv_len) = (width as usize / 2).checked_mul(height as usize / 2)
                    && let Some(expected) =
                        uv_len.checked_mul(2).and_then(|u2| y_len.checked_add(u2))
                    && raw_bytes.len() == expected
                {
                    let buf = Bytes::from(raw_bytes);
                    let frame = CameraFrameI420 {
                        width,
                        height,
                        pts_us,
                        y_plane: buf.slice(..y_len),
                        u_plane: buf.slice(y_len..y_len + uv_len),
                        v_plane: buf.slice(y_len + uv_len..),
                    };
                    let _ = vcam.push_frame_i420(&frame);
                }
            }
        }
        "file_cancel" => {
            let tid = val.get("transfer_id").and_then(|v| v.as_u64()).unwrap_or(0);
            if let Some(recv_arc) = state.incoming_files.remove(&tid) {
                recv_arc.lock().unwrap().discard_part();
            }
        }
        "clipboard" => {
            let allow_c2h = hset.clipboard_enabled
                && hset.clipboard_direction != "host_to_client"
                && state.host_perms.can_clipboard();
            let max_clip_bytes = (hset.clipboard_max_mb.clamp(1, 256) as usize) * 1024 * 1024;
            if allow_c2h
                && let Some(text) = val.get("text").and_then(|v| v.as_str())
                && text.len() <= max_clip_bytes
                && let Some(cb) = gw.clipboard.clone()
            {
                let bytes = Bytes::copy_from_slice(text.as_bytes());
                let meta = ClipboardOfferMeta {
                    offer_id: 900_001,
                    sha256_hash: sha256_bytes(&bytes),
                    formats: vec![ClipboardFormatMeta {
                        mime_type: "text/plain;charset=utf-8".to_owned(),
                        byte_len: bytes.len() as u64,
                    }],
                };
                if let Ok(permit) = state.task_sem.0.clone().try_acquire_owned() {
                    let fetcher: Arc<dyn ClipboardLazyFetcher> =
                        Arc::new(InlineStaticClipboardFetcher { data: bytes });
                    tokio::spawn(async move {
                        let _permit = permit;
                        if let Err(err) = cb.advertise_remote_offer(meta, fetcher).await {
                            tracing::warn!(%err, "WebRTC remote text clipboard apply failed");
                        }
                    });
                }
            }
        }
        "clipboard_image" => {
            let allow_c2h = hset.clipboard_enabled
                && hset.clipboard_direction != "host_to_client"
                && state.host_perms.can_clipboard();
            let max_clip_bytes = (hset.clipboard_max_mb.clamp(1, 256) as usize) * 1024 * 1024;
            let raw_cap = max_clip_bytes.min(8 * 1024 * 1024);
            let b64_cap = raw_cap.div_ceil(3) * 4 + 16;
            if allow_c2h
                && let Some(b64) = val.get("data_b64").and_then(|v| v.as_str())
                && b64.len() <= b64_cap
                && let Some(raw_png) = decode_base64(b64)
                && raw_png.len() <= raw_cap
                && raw_png.starts_with(b"\x89PNG\r\n\x1a\n")
                && let Some(cb) = gw.clipboard.clone()
            {
                let bytes = Bytes::from(raw_png);
                let meta = ClipboardOfferMeta {
                    offer_id: 900_002,
                    sha256_hash: sha256_bytes(&bytes),
                    formats: vec![ClipboardFormatMeta {
                        mime_type: "image/png".to_owned(),
                        byte_len: bytes.len() as u64,
                    }],
                };
                if let Ok(permit) = state.task_sem.0.clone().try_acquire_owned() {
                    let fetcher: Arc<dyn ClipboardLazyFetcher> =
                        Arc::new(InlineStaticClipboardFetcher { data: bytes });
                    tokio::spawn(async move {
                        let _permit = permit;
                        if let Err(err) = cb.advertise_remote_offer(meta, fetcher).await {
                            tracing::warn!(%err, "WebRTC remote image clipboard apply failed");
                        }
                    });
                }
            }
        }
        _ => {}
    }
    replies
}

fn parse_hex_32(hex: &str) -> Option<[u8; 32]> {
    let trimmed = hex.trim();
    if !trimmed.is_ascii() || trimmed.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (slot, pair) in out
        .iter_mut()
        .zip(trimmed.as_bytes().as_chunks::<2>().0.iter())
    {
        let s = std::str::from_utf8(pair).ok()?;
        *slot = u8::from_str_radix(s, 16).ok()?;
    }
    Some(out)
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(input.len() * 3 / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for b in input.bytes() {
        if b.is_ascii_whitespace() || b == b'=' {
            continue;
        }
        let val: u32 = match b {
            b'A'..=b'Z' => u32::from(b - b'A'),
            b'a'..=b'z' => u32::from(b - b'a' + 26),
            b'0'..=b'9' => u32::from(b - b'0' + 52),
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

fn dom_code_to_hid_usage(code: &str) -> Option<u16> {
    if let Some(ch) = code.strip_prefix("Key")
        && ch.len() == 1
    {
        let b = ch.as_bytes()[0];
        if b.is_ascii_uppercase() {
            return Some(0x04 + u16::from(b - b'A'));
        }
    }
    if let Some(d) = code.strip_prefix("Digit")
        && d.len() == 1
    {
        return match d.as_bytes()[0] {
            b'1'..=b'9' => Some(0x1E + u16::from(d.as_bytes()[0] - b'1')),
            b'0' => Some(0x27),
            _ => None,
        };
    }
    match code {
        "Enter" => Some(0x28),
        "Escape" => Some(0x29),
        "Backspace" => Some(0x2A),
        "Tab" => Some(0x2B),
        "Space" => Some(0x2C),
        "Minus" => Some(0x2D),
        "Equal" => Some(0x2E),
        "BracketLeft" => Some(0x2F),
        "BracketRight" => Some(0x30),
        "Backslash" => Some(0x31),
        "Semicolon" => Some(0x33),
        "Quote" => Some(0x34),
        "Backquote" => Some(0x35),
        "Comma" => Some(0x36),
        "Period" => Some(0x37),
        "Slash" => Some(0x38),
        "ArrowRight" => Some(0x4F),
        "ArrowLeft" => Some(0x50),
        "ArrowDown" => Some(0x51),
        "ArrowUp" => Some(0x52),
        "ControlLeft" => Some(0xE0),
        "ShiftLeft" => Some(0xE1),
        "AltLeft" => Some(0xE2),
        "MetaLeft" => Some(0xE3),
        "ControlRight" => Some(0xE4),
        "ShiftRight" => Some(0xE5),
        "AltRight" => Some(0xE6),
        _ => None,
    }
}

fn load_web_tls_acceptor(
    cert_path: &Path,
    key_path: &Path,
) -> Result<tokio_rustls::TlsAcceptor, HostError> {
    use rustls_pki_types::pem::PemObject;
    use rustls_pki_types::{CertificateDer, PrivateKeyDer};

    let certs: Vec<CertificateDer<'static>> = CertificateDer::pem_file_iter(cert_path)
        .map_err(|e| HostError::Config(format!("failed to read web TLS cert: {e}")))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| HostError::Config(format!("invalid PEM in web TLS cert: {e}")))?;
    let key = PrivateKeyDer::from_pem_file(key_path)
        .map_err(|e| HostError::Config(format!("failed to read web TLS key: {e}")))?;

    let mut cfg = tokio_rustls::rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .map_err(|e| HostError::Config(format!("invalid web TLS config: {e}")))?;
    cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
    Ok(tokio_rustls::TlsAcceptor::from(Arc::new(cfg)))
}

async fn handle_http_connection<S>(
    gw: Arc<Str0mWebRtcGateway>,
    mut stream: S,
    peer_addr: SocketAddr,
    is_https: bool,
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut raw = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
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
        if let Some(pos) = find_header_end(&raw) {
            header_end = pos;
            break;
        }
        if raw.len() > 32 * 1024 {
            let _ = write_http_response(&mut stream, 431, "text/plain", b"Headers Too Large", None)
                .await;
            return;
        }
    }

    let header_str = String::from_utf8_lossy(&raw[..header_end]).into_owned();
    let mut lines = header_str.lines();
    let Some(req_line) = lines.next() else {
        return;
    };
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_owned();
    let raw_path = parts.next().unwrap_or("/");
    let path = raw_path.split('?').next().unwrap_or("/").to_owned();

    let mut content_length: usize = 0;
    let mut saw_content_length = false;
    let mut content_type: Option<String> = None;
    let mut host_hdr: Option<String> = None;
    let mut origin_hdr: Option<String> = None;
    let mut sec_fetch_site: Option<String> = None;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            if key.eq_ignore_ascii_case("content-type") {
                content_type = Some(v.trim().to_owned());
            } else if key.eq_ignore_ascii_case("host") {
                if host_hdr.is_some() {
                    let _ = write_http_response(
                        &mut stream,
                        400,
                        "application/json",
                        br#"{"error":"duplicate_host_header"}"#,
                        None,
                    )
                    .await;
                    return;
                }
                host_hdr = Some(v.trim().to_owned());
            } else if key.eq_ignore_ascii_case("origin") {
                if origin_hdr.is_some() {
                    let _ = write_http_response(
                        &mut stream,
                        400,
                        "application/json",
                        br#"{"error":"duplicate_origin_header"}"#,
                        None,
                    )
                    .await;
                    return;
                }
                origin_hdr = Some(v.trim().to_owned());
            } else if key.eq_ignore_ascii_case("sec-fetch-site") {
                if sec_fetch_site.is_some() {
                    let _ = write_http_response(
                        &mut stream,
                        400,
                        "application/json",
                        br#"{"error":"duplicate_sec_fetch_site_header"}"#,
                        None,
                    )
                    .await;
                    return;
                }
                sec_fetch_site = Some(v.trim().to_owned());
            }
            if key.eq_ignore_ascii_case("transfer-encoding") {
                let _ = write_http_response(
                    &mut stream,
                    400,
                    "application/json",
                    br#"{"error":"transfer_encoding_unsupported"}"#,
                    None,
                )
                .await;
                return;
            }
            if key.eq_ignore_ascii_case("content-length") {
                if saw_content_length {
                    let _ = write_http_response(
                        &mut stream,
                        400,
                        "application/json",
                        br#"{"error":"duplicate_content_length"}"#,
                        None,
                    )
                    .await;
                    return;
                }
                let Ok(parsed) = v.trim().parse::<usize>() else {
                    let _ = write_http_response(
                        &mut stream,
                        400,
                        "application/json",
                        br#"{"error":"invalid_content_length"}"#,
                        None,
                    )
                    .await;
                    return;
                };
                saw_content_length = true;
                content_length = parsed;
            }
        }
    }
    if content_length > 256 * 1024 {
        let _ =
            write_http_response(&mut stream, 413, "text/plain", b"Payload Too Large", None).await;
        return;
    }

    let body_start = header_end + 4;
    while raw.len() < body_start + content_length {
        let Ok(n) = tokio::time::timeout_at(deadline, stream.read(&mut chunk))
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

    // Defeat DNS rebinding attacks by validating the HTTP Host header against IP literals,
    // localhost, mDNS (.local), Tailscale MagicDNS (.ts.net), and configured Host names (M-7).
    if let Some(ref raw_host) = host_hdr {
        let configured_name = gw.current_settings().host_name;
        if !is_allowed_http_host_header(raw_host, &configured_name) {
            let _ = write_http_response(
                &mut stream,
                403,
                "application/json",
                br#"{"error":"invalid_host_header"}"#,
                None,
            )
            .await;
            return;
        }
    }

    // Hard security boundary: external WebRTC portal (48991) NEVER serves /admin routes.
    let path_no_query = path.split('?').next().unwrap_or(path.as_str());
    if path_no_query == "/admin" || path_no_query.starts_with("/admin/") {
        let _ = write_http_response(&mut stream, 404, "text/plain", b"Not Found", None).await;
        return;
    }

    match (method.as_str(), path_no_query) {
        ("GET", "/api/status") => {
            let codecs: Vec<String> = gw
                .video_factory
                .probe_encoder_capabilities()
                .into_iter()
                .map(|c| format!("{:?}", c.codec))
                .collect();
            let hset = gw.current_settings();
            let privacy_supported = gw.privacy.read().unwrap().is_supported();
            let gamepad_supported = gw
                .gamepad
                .read()
                .unwrap()
                .as_ref()
                .is_some_and(|g| g.is_supported());
            let has_pw = hset.unattended_password_hash.is_some();
            let payload = serde_json::to_vec(&WebStatusResponse {
                host_name: hset.host_name,
                platform_os: gw.platform_os.clone(),
                codecs,
                pin_required: true,
                is_https,
                unattended_password_accepted: is_https && has_pw,
                unattended_password_over_https_only: !is_https && has_pw,
                require_session_approval: hset.require_session_approval,
                privacy_supported,
                gamepad_supported,
                allow_file_browser_delete: hset.allow_file_browser_delete,
            })
            .unwrap_or_default();
            let _ = write_http_response(&mut stream, 200, "application/json", &payload, None).await;
        }
        ("POST", "/api/webrtc/offer") => {
            // Defeat CSRF / cross-origin simple-POST PIN-burn & DNS rebinding (M-1)
            let ct_ok = content_type.as_deref().is_some_and(|ct| {
                ct.split(';')
                    .next()
                    .unwrap_or("")
                    .trim()
                    .eq_ignore_ascii_case("application/json")
            });
            if !ct_ok {
                let _ = write_http_response(
                    &mut stream,
                    415,
                    "application/json",
                    br#"{"error":"unsupported_media_type"}"#,
                    None,
                )
                .await;
                return;
            }
            if let Some(sfs) = sec_fetch_site.as_deref()
                && !sfs.eq_ignore_ascii_case("same-origin")
                && !sfs.eq_ignore_ascii_case("none")
            {
                let _ = write_http_response(
                    &mut stream,
                    403,
                    "application/json",
                    br#"{"error":"cross_site_rejected"}"#,
                    None,
                )
                .await;
                return;
            }
            if let Some(origin) = origin_hdr.as_deref() {
                let expected_prefix = if is_https { "https://" } else { "http://" };
                let origin_authority = origin
                    .strip_prefix(expected_prefix)
                    .map(|s| s.split('/').next().unwrap_or(""));
                let same_origin = origin_authority.is_some_and(|oa| {
                    host_hdr
                        .as_deref()
                        .is_some_and(|h| oa.eq_ignore_ascii_case(h))
                });
                if !same_origin {
                    let _ = write_http_response(
                        &mut stream,
                        403,
                        "application/json",
                        br#"{"error":"origin_mismatch"}"#,
                        None,
                    )
                    .await;
                    return;
                }
            }
            match serde_json::from_slice::<WebRtcOfferRequest>(body) {
                Ok(offer_req) => {
                    match gw
                        .accept_webrtc_offer(peer_addr.ip(), is_https, offer_req)
                        .await
                    {
                        Ok((status, json)) => {
                            let _ = write_http_response(
                                &mut stream,
                                status,
                                "application/json",
                                json.as_bytes(),
                                None,
                            )
                            .await;
                        }
                        Err((status, json)) => {
                            let extra = if status == 429 {
                                Some("Retry-After: 60")
                            } else {
                                None
                            };
                            let _ = write_http_response(
                                &mut stream,
                                status,
                                "application/json",
                                json.as_bytes(),
                                extra,
                            )
                            .await;
                        }
                    }
                }
                Err(e) => {
                    let msg = serde_json::json!({ "error": format!("bad_json: {e}") }).to_string();
                    let _ = write_http_response(
                        &mut stream,
                        400,
                        "application/json",
                        msg.as_bytes(),
                        None,
                    )
                    .await;
                }
            }
        }
        ("GET", _) => {
            if let Some((asset, mime)) = load_embedded_asset(&path) {
                let _ = write_http_response(&mut stream, 200, mime, &asset, None).await;
            } else {
                let _ =
                    write_http_response(&mut stream, 404, "text/plain", b"Not Found", None).await;
            }
        }
        _ => {
            let _ =
                write_http_response(&mut stream, 405, "text/plain", b"Method Not Allowed", None)
                    .await;
        }
    }
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((triple >> 6) & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(triple & 0x3F) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Validate an HTTP `Host` header against DNS rebinding attacks (M-7).
/// Permits: IPv4/IPv6 literals (with optional `:port`), `localhost` / `*.localhost`,
/// `*.local` (mDNS), `*.ts.net` (Tailscale MagicDNS), or the configured/system hostname.
pub(crate) fn is_allowed_http_host_header(raw_host: &str, configured_host_name: &str) -> bool {
    let trimmed = raw_host.trim();
    if trimmed.is_empty() || trimmed.len() > 255 {
        return false;
    }
    let host_only = if let Some(rest) = trimmed.strip_prefix('[') {
        let Some((ipv6_part, after)) = rest.split_once(']') else {
            return false;
        };
        if !after.is_empty() {
            let Some(port_s) = after.strip_prefix(':') else {
                return false;
            };
            if port_s.parse::<u16>().is_err() {
                return false;
            }
        }
        return ipv6_part.parse::<std::net::Ipv6Addr>().is_ok();
    } else if let Some((h, port_s)) = trimmed.rsplit_once(':') {
        if port_s.parse::<u16>().is_err() {
            return false;
        }
        h
    } else {
        trimmed
    };

    if host_only.parse::<IpAddr>().is_ok() {
        return true;
    }
    let lower = host_only.trim_end_matches('.').to_ascii_lowercase();
    if lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".ts.net")
    {
        return true;
    }
    let cfg_lower = configured_host_name.trim().to_ascii_lowercase();
    if !cfg_lower.is_empty() && lower == cfg_lower {
        return true;
    }
    if let Ok(env_host) = std::env::var("HOSTNAME")
        && !env_host.trim().is_empty()
        && lower == env_host.trim().to_ascii_lowercase()
    {
        return true;
    }
    false
}

async fn write_http_response<S: AsyncWrite + Unpin>(
    stream: &mut S,
    status: u16,
    content_type: &str,
    body: &[u8],
    extra_header: Option<&str>,
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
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
         Connection: close\r\n",
        body.len()
    );
    if let Some(h) = extra_header {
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
    .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "http response write timeout"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{PinRateLimiter, TestPatternPipelineFactory, TrustStore};
    use prismlink_protocol::IdentityKeypair;

    struct RecordingInput {
        keys: Mutex<Vec<(u16, bool)>>,
        buttons: Mutex<Vec<(MouseButton, bool)>>,
        injected_texts: Mutex<Vec<String>>,
        rel_moves: Mutex<Vec<(f32, f32)>>,
    }

    impl RecordingInput {
        fn new() -> Self {
            Self {
                keys: Mutex::default(),
                buttons: Mutex::default(),
                injected_texts: Mutex::new(Vec::new()),
                rel_moves: Mutex::new(Vec::new()),
            }
        }
    }

    impl InputInjector for RecordingInput {
        fn move_mouse_relative(&self, dx: f32, dy: f32) -> Result<(), HostError> {
            self.rel_moves.lock().unwrap().push((dx, dy));
            Ok(())
        }
        fn move_mouse_absolute(&self, _x: f32, _y: f32, _d: u32) -> Result<(), HostError> {
            Ok(())
        }
        fn mouse_button(&self, b: MouseButton, p: bool) -> Result<(), HostError> {
            self.buttons.lock().unwrap().push((b, p));
            Ok(())
        }
        fn mouse_scroll(&self, _dx: f32, _dy: f32) -> Result<(), HostError> {
            Ok(())
        }
        fn key_event(&self, hid: u16, p: bool) -> Result<(), HostError> {
            self.keys.lock().unwrap().push((hid, p));
            Ok(())
        }
        fn inject_utf8_text(&self, text: &str) -> Result<(), HostError> {
            self.injected_texts.lock().unwrap().push(text.to_owned());
            Ok(())
        }
    }

    async fn http_request(addr: SocketAddr, raw_req: &str) -> (u16, String) {
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(raw_req.as_bytes()).await.unwrap();
        let mut resp = Vec::new();
        let _ = s.read_to_end(&mut resp).await;
        let text = String::from_utf8_lossy(&resp).into_owned();
        let status = text
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|c| c.parse::<u16>().ok())
            .unwrap_or(0);
        let body = text
            .split_once("\r\n\r\n")
            .map(|(_, b)| b.to_owned())
            .unwrap_or_default();
        (status, body)
    }

    #[test]
    fn web_permissions_survive_backpressure_and_release_paused_transfers() {
        let dir = std::env::temp_dir().join(format!("web-permissions-{}", std::process::id()));
        let mut peer = WebPeerState::default();
        let permissions = peer.host_perms;
        let receiver = IncomingFileReceiver::create_resumable(
            17,
            &dir,
            None,
            "incoming.bin",
            20,
            [0; 32],
            100,
            0,
        )
        .unwrap()
        .0;
        peer.incoming_files
            .insert(17, Arc::new(Mutex::new(receiver)));
        let send_path = dir.join("outgoing.bin");
        std::fs::write(&send_path, b"abcd").unwrap();
        peer.pending_downloads.push_back(PendingWebDownload {
            request_id: 7,
            filename: "outgoing.bin".into(),
            total_bytes: 4,
            sha256_hex: String::new(),
            started: true,
            offset: 0,
            pending_chunk: None,
            file: std::fs::File::open(&send_path).unwrap(),
        });
        let mut replies = VecDeque::new();
        peer.update_permissions(
            SessionPermissions {
                allow_file_transfer: false,
                ..permissions
            },
            &mut replies,
        );
        assert!(peer.incoming_files.is_empty() && peer.pending_downloads.is_empty());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        flush_web_replies(&mut replies, |_| Ok::<_, ()>(false)).unwrap();
        assert_eq!(replies.len(), 3);
        peer.update_permissions(permissions, &mut replies);
        let mut sent = Vec::new();
        flush_web_replies(&mut replies, |bytes| {
            sent.push(serde_json::from_slice::<serde_json::Value>(bytes).unwrap());
            Ok::<_, ()>(true)
        })
        .unwrap();
        assert!(replies.is_empty());
        assert_eq!(sent[0]["permissions"]["allow_file_transfer"], false);
        assert_eq!(sent[1]["transfer_id"], 17);
        assert_eq!(sent[2]["request_id"], 7);
        assert_eq!(sent[3]["permissions"]["allow_file_transfer"], true);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn web_directory_pages_preserve_order_and_legacy_clients_get_one_response() {
        let list = crate::FileBrowserListResult {
            current_path: "work".into(),
            root_label: "Host".into(),
            entries: (0..1500)
                .map(|i| crate::FileBrowserEntryDto {
                    name: format!("文档-{i}"),
                    rel_path: format!("work/文档-{i}"),
                    is_dir: false,
                    size_bytes: i,
                    modified_unix_secs: 123,
                })
                .collect(),
        };
        let legacy = web_directory_replies(7, list.clone(), false);
        assert_eq!(legacy.len(), 1);
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&legacy[0]).unwrap()["ok"],
            false
        );
        let pages = web_directory_replies(8, list, true);
        assert!(pages.len() > 1);
        let mut n = 0;
        for (i, page) in pages.iter().enumerate() {
            assert!(page.len() <= WEB_DIRECTORY_PAGE_BYTES);
            let msg: serde_json::Value = serde_json::from_str(page).unwrap();
            assert_eq!(msg["request_id"], 8);
            assert_eq!(msg["more"], i + 1 < pages.len());
            for entry in msg["entries"].as_array().unwrap() {
                assert_eq!(entry["size_bytes"], n);
                n += 1;
            }
        }
        assert_eq!(n, 1500);
    }

    #[test]
    fn web_download_retries_unaccepted_start_and_chunks_without_skipping_bytes() {
        let path = std::env::temp_dir().join(format!("web-pump-{}", std::process::id()));
        std::fs::write(&path, b"abcdefg").unwrap();
        let mut dl = PendingWebDownload {
            request_id: 1,
            filename: "demo".into(),
            total_bytes: 7,
            sha256_hex: String::new(),
            started: false,
            file: std::fs::File::open(&path).unwrap(),
            offset: 0,
            pending_chunk: None,
        };
        let mut buf = [0; 3];
        assert_eq!(
            dl.pump(&mut buf, |_| Ok(false)).unwrap(),
            DownloadStep::Blocked
        );
        assert!(!dl.started);
        let mut delivered = Vec::new();
        for expected in [0, 3, 6] {
            assert_eq!(
                dl.pump(&mut buf, |bytes| {
                    let msg: serde_json::Value = serde_json::from_slice(bytes).unwrap();
                    Ok(msg["type"] == "file_download_start")
                })
                .unwrap(),
                DownloadStep::Blocked
            );
            assert_eq!(dl.offset, expected);
            let step = dl
                .pump(&mut buf, |bytes| {
                    let msg: serde_json::Value = serde_json::from_slice(bytes).unwrap();
                    assert_eq!(msg["offset"], expected);
                    assert_eq!(msg["is_last"], expected == 6);
                    delivered.extend(decode_base64(msg["data_b64"].as_str().unwrap()).unwrap());
                    Ok(true)
                })
                .unwrap();
            assert_eq!(
                step,
                if expected == 6 {
                    DownloadStep::Done
                } else {
                    DownloadStep::Sent
                }
            );
        }
        assert_eq!(delivered, b"abcdefg");
        drop(dl);
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn web_gateway_serves_embedded_vite_app_and_rate_limits_pin_bruteforce() {
        let host_id = IdentityKeypair::generate().node_id();
        let pairing = Arc::new(Mutex::new(PairingManager::new(
            host_id,
            false,
            TrustStore::new(),
        )));
        let _pin = pairing.lock().unwrap().issue_pin(Instant::now());

        let gw = Str0mWebRtcGateway::new(
            "TestHost".to_owned(),
            "linux",
            Arc::new(TestPatternPipelineFactory::default()),
            Arc::new(RecordingInput::new()),
            None,
            None,
            pairing,
        );
        let running = gw
            .start_http_server("127.0.0.1:0".parse().unwrap(), None, None)
            .await
            .unwrap();

        // 1. Embedded index.html served cleanly
        let (st, html) = http_request(
            running.local_addr,
            "GET / HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await;
        assert_eq!(st, 200);
        assert!(html.contains("PrismLink"));

        // 2. GET /api/status returns valid JSON metadata
        let (st, status_json) = http_request(
            running.local_addr,
            "GET /api/status HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await;
        assert_eq!(st, 200);
        assert!(status_json.contains("TestHost"));

        // 2b. External WebRTC port MUST strictly reject all /admin routes with 404
        let (st_admin, _) = http_request(
            running.local_addr,
            "GET /admin HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await;
        assert_eq!(st_admin, 404);
        let (st_admin_api, _) = http_request(
            running.local_addr,
            "GET /admin/api/overview HTTP/1.1\r\nHost: localhost\r\n\r\n",
        )
        .await;
        assert_eq!(st_admin_api, 404);

        // 3. 5 wrong PIN attempts -> 401; 6th attempt -> 429 Too Many Requests!
        let bad_body = r#"{"pin":"000000","sdp":"v=0\r\n"}"#;
        let bad_req = format!(
            "POST /api/webrtc/offer HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{bad_body}",
            bad_body.len()
        );
        for _ in 0..PinRateLimiter::MAX_FAILURES_PER_WINDOW {
            let (code, _) = http_request(running.local_addr, &bad_req).await;
            assert_eq!(code, 401);
        }
        let (code, err_body) = http_request(running.local_addr, &bad_req).await;
        assert_eq!(code, 429, "expected 429 rate-limit, got {code}: {err_body}");
        assert!(err_body.contains("too_many_attempts"));

        running.stop();
    }

    #[tokio::test]
    async fn str0m_webrtc_offer_answer_and_datachannel_control_roundtrip() {
        let host_id = IdentityKeypair::generate().node_id();
        let pairing = Arc::new(Mutex::new(PairingManager::new(
            host_id,
            false,
            TrustStore::new(),
        )));
        let pin = pairing.lock().unwrap().issue_pin(Instant::now()).pin;
        let input = Arc::new(RecordingInput::new());

        let gw = Str0mWebRtcGateway::new(
            "WebRtcHost".to_owned(),
            "linux",
            Arc::new(TestPatternPipelineFactory::default()),
            input.clone(),
            None,
            None,
            pairing,
        );
        let running = gw
            .start_http_server("127.0.0.1:0".parse().unwrap(), None, None)
            .await
            .unwrap();

        // Build a real peer str0m Rtc client simulating a browser offer with video + DataChannel
        ensure_str0m_crypto();
        let client_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let client_addr = client_udp.local_addr().unwrap();
        let mut client_rtc = Rtc::builder()
            .clear_codecs()
            .enable_h264(true)
            .enable_opus(true, false)
            .build(Instant::now());
        client_rtc.add_local_candidate(Candidate::host(client_addr, "udp").unwrap());

        let mut changes = client_rtc.sdp_api();
        let _vid_mid = changes.add_media(
            MediaKind::Video,
            str0m::media::Direction::RecvOnly,
            None,
            None,
            None,
        );
        let dc_id = changes.add_channel("prismlink-control".to_owned());
        let (offer, pending) = changes.apply().unwrap();

        let req_json = serde_json::json!({
            "pin": pin,
            "sdp": offer.to_sdp_string(),
            "preferred_codec": "h264",
            "max_bitrate_kbps": 15000
        })
        .to_string();
        let raw_http = format!(
            "POST /api/webrtc/offer HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{req_json}",
            req_json.len()
        );
        let (status, resp_body) = http_request(running.local_addr, &raw_http).await;
        assert_eq!(status, 200, "offer failed: {resp_body}");

        let answer_val: serde_json::Value = serde_json::from_str(&resp_body).unwrap();
        let answer_sdp = answer_val["sdp"].as_str().unwrap();
        let answer = str0m::change::SdpAnswer::from_sdp_string(answer_sdp).unwrap();
        client_rtc.sdp_api().accept_answer(pending, answer).unwrap();

        // Pump ICE/DTLS/SCTP handshake and send control JSON over DataChannel
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut sent_dc = false;
        let mut buf = vec![0u8; 2048];
        while Instant::now() < deadline {
            let timeout = loop {
                match client_rtc.poll_output().unwrap() {
                    Output::Timeout(t) => break t,
                    Output::Transmit(t) => {
                        let _ = client_udp.send_to(&t.contents, t.destination).await;
                    }
                    Output::Event(Event::ChannelOpen(cid, _)) if cid == dc_id && !sent_dc => {
                        if let Some(mut ch) = client_rtc.channel(cid) {
                            let _ = ch.write(false, br#"{"type":"mouse_rel","dx":42,"dy":-18}"#);
                            let _ = ch.write(
                                false,
                                r#"{"type":"asr_text","text":"你好 PrismLink Web!"}"#.as_bytes(),
                            );
                            sent_dc = true;
                        }
                    }
                    _ => {}
                }
            };
            if sent_dc && !input.injected_texts.lock().unwrap().is_empty() {
                break;
            }
            let wait = timeout
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(20));
            tokio::select! {
                _ = tokio::time::sleep(wait) => {
                    let _ = client_rtc.handle_input(Input::Timeout(Instant::now()));
                }
                Ok((n, src)) = client_udp.recv_from(&mut buf) => {
                    if let Ok(r) = Receive::new(Protocol::Udp, src, client_addr, &buf[..n]) {
                        let _ = client_rtc.handle_input(Input::Receive(Instant::now(), r));
                    }
                }
            }
        }

        assert!(sent_dc, "WebRTC DataChannel should have opened");
        assert_eq!(
            input.injected_texts.lock().unwrap().as_slice(),
            &["你好 PrismLink Web!".to_owned()]
        );
        assert_eq!(input.rel_moves.lock().unwrap().as_slice(), &[(42.0, -18.0)]);

        running.stop();
    }

    #[derive(Default)]
    struct RecordingPads {
        attached: Mutex<Vec<u8>>,
        detached: Mutex<Vec<u8>>,
        states: Mutex<Vec<(u8, u32)>>,
        feedback: Mutex<Vec<prismlink_media_common::GamepadHapticsEvent>>,
    }

    impl GamepadInjector for RecordingPads {
        fn is_supported(&self) -> bool {
            true
        }
        fn max_slots(&self) -> u8 {
            2
        }
        fn attach(&self, slot: u8, _: GamepadKind) -> Result<(), HostError> {
            self.attached.lock().unwrap().push(slot);
            Ok(())
        }
        fn detach(&self, slot: u8) -> Result<(), HostError> {
            self.detached.lock().unwrap().push(slot);
            Ok(())
        }
        fn update_state(&self, slot: u8, state: &GamepadState) -> Result<(), HostError> {
            self.states.lock().unwrap().push((slot, state.buttons));
            Ok(())
        }
        fn poll_haptics(&self) -> Vec<prismlink_media_common::GamepadHapticsEvent> {
            std::mem::take(&mut *self.feedback.lock().unwrap())
        }
    }

    #[test]
    fn shared_gamepad_routes_feedback_and_reclaims_slots_on_revocation() {
        use prismlink_media_common::GamepadHapticsEvent;
        let arbiter = crate::ControlArbiter::new(Arc::new(RecordingInput::new()));
        arbiter.set_shared_control_mode(true, false);
        let pads = Arc::new(RecordingPads::default());
        let device: Arc<dyn GamepadInjector> = pads.clone();
        let attach = |id, slot| arbiter.attach_pad(id, slot, GamepadKind::Xbox360, &device);
        for id in 1..=3 {
            let (tx, _) = watch::channel(SessionPermissions::default());
            arbiter.register(
                id,
                id.to_string(),
                SessionPermissions::default(),
                id == 2,
                tx,
                false,
            );
        }
        assert!(attach(1, 4).is_err());
        attach(1, 0).unwrap();
        attach(2, 0).unwrap();
        attach(2, 0).unwrap();
        assert!(attach(3, 0).is_err());
        arbiter.detach_pad(3, 0);
        arbiter.update_pad(3, 0, |s| s.buttons = 16);
        assert!(attach(3, 0).is_err());
        arbiter.update_pad(3, 0, |s| s.buttons |= 8);
        assert!(pads.states.lock().unwrap().is_empty());
        assert_eq!(*pads.attached.lock().unwrap(), [0, 1]);
        let event = |slot| GamepadHapticsEvent {
            slot,
            low_freq_motor: 123,
            high_freq_motor: 456,
            left_trigger_motor: 0,
            right_trigger_motor: 0,
        };
        pads.feedback.lock().unwrap().push(event(1));
        assert!(arbiter.pad_feedback(1, &device).is_empty());
        assert_eq!(arbiter.pad_feedback(2, &device), [event(0)]);
        let restricted = SessionPermissions {
            allow_gamepad: false,
            ..Default::default()
        };
        arbiter.update_base_permissions(2, restricted, false, false);
        assert_eq!(*pads.detached.lock().unwrap(), [1]);
        assert!(attach(2, 0).is_err());
        pads.feedback.lock().unwrap().push(event(1));
        attach(3, 0).unwrap();
        assert_eq!(pads.states.lock().unwrap().last(), Some(&(1, 8)));
        assert!(arbiter.pad_feedback(3, &device).is_empty());
        arbiter.set_shared_control_mode(false, false);
        assert!(attach(3, 0).is_err());
        assert_eq!(*pads.detached.lock().unwrap(), [1, 1]);
        arbiter.enable_gamepads(false);
        assert!(attach(1, 0).is_err());
        arbiter.enable_gamepads(true);
        attach(1, 0).unwrap();
        arbiter.unregister(1, false, false);
        assert_eq!(*pads.detached.lock().unwrap(), [1, 1, 0, 0]);
        assert_eq!(
            *pads.states.lock().unwrap(),
            [(1, 0), (1, 8), (1, 0), (0, 0), (0, 0)]
        );
    }

    #[test]
    fn native_pad_drops_stale_buttons_on_global_pause_and_unplug() {
        let arbiter = crate::ControlArbiter::new(Arc::new(RecordingInput::new()));
        let pads = Arc::new(RecordingPads::default());
        let device: Arc<dyn GamepadInjector> = pads.clone();
        let (tx, _) = watch::channel(SessionPermissions::default());
        arbiter.register(
            1,
            "native".into(),
            SessionPermissions::default(),
            false,
            tx,
            false,
        );
        for unplug in [false, true] {
            arbiter
                .attach_pad(1, 0, GamepadKind::Xbox360, &device)
                .unwrap();
            arbiter.update_pad(1, 0, |s| s.buttons = 2);
            if unplug {
                arbiter.detach_pad(1, 0);
                arbiter.update_pad(1, 0, |s| s.buttons = 2);
            } else {
                arbiter.enable_gamepads(false);
                arbiter.update_pad(1, 0, |s| s.buttons = 4);
                arbiter.enable_gamepads(true);
            }
            arbiter
                .attach_pad(1, 0, GamepadKind::Xbox360, &device)
                .unwrap();
            arbiter.update_pad(1, 0, |s| s.left_stick_x = 512);
            assert_eq!(pads.states.lock().unwrap().last(), Some(&(0, 0)));
        }
    }

    #[test]
    fn web_gamepad_unplug_pause_and_reordered_frames() {
        let pairing = Arc::new(Mutex::new(PairingManager::new(
            IdentityKeypair::generate().node_id(),
            false,
            TrustStore::new(),
        )));
        let pads = Arc::new(RecordingPads::default());
        let gw = Str0mWebRtcGateway::new(
            "Pads".into(),
            "linux",
            Arc::new(TestPatternPipelineFactory::default()),
            Arc::new(RecordingInput::new()),
            None,
            None,
            pairing,
        )
        .with_gamepad(pads.clone());
        let mut a = WebPeerState::default();
        let mut b = WebPeerState::default();
        let down = r#"{"type":"gamepad_state","slot":0,"buttons":1,"seq":1}"#;
        let pause = r#"{"type":"view_only","enabled":true}"#;
        handle_web_control_json(&gw, &mut a, down);
        handle_web_control_json(
            &gw,
            &mut b,
            r#"{"type":"gamepad_state","slot":0,"buttons":2}"#,
        );
        assert_eq!(*pads.states.lock().unwrap(), [(0, 1), (1, 2)]);
        handle_web_control_json(&gw, &mut a, r#"{"type":"gamepad_detach","slot":0,"seq":3}"#);
        handle_web_control_json(
            &gw,
            &mut a,
            r#"{"type":"gamepad_state","slot":0,"buttons":3,"seq":2}"#,
        );
        assert_eq!(*pads.attached.lock().unwrap(), [0, 1]);
        assert_eq!(*pads.detached.lock().unwrap(), [0]);
        handle_web_control_json(
            &gw,
            &mut a,
            r#"{"type":"gamepad_state","slot":0,"buttons":1,"seq":4}"#,
        );
        handle_web_control_json(&gw, &mut b, pause);
        handle_web_control_json(&gw, &mut b, down);
        assert_eq!(*pads.detached.lock().unwrap(), [0, 1]);
        assert_eq!(
            *pads.states.lock().unwrap(),
            [(0, 1), (1, 2), (0, 0), (0, 1), (1, 0)]
        );
        drop(a);
        drop(b);
        assert_eq!(*pads.detached.lock().unwrap(), [0, 1, 0]);
    }

    #[test]
    fn web_shared_holds_survive_chords_and_view_only() {
        let host_id = IdentityKeypair::generate().node_id();
        let pairing = Arc::new(Mutex::new(PairingManager::new(
            host_id,
            false,
            TrustStore::new(),
        )));
        let input = Arc::new(RecordingInput::new());
        let gw = Str0mWebRtcGateway::new(
            "WebCtrlHost".to_owned(),
            "linux",
            Arc::new(TestPatternPipelineFactory::default()),
            input.clone(),
            None,
            None,
            pairing,
        );
        let mut a = WebPeerState::default();
        let mut b = WebPeerState::default();
        for peer in [&mut a, &mut b] {
            handle_web_control_json(
                &gw,
                peer,
                r#"{"type":"key","code":"ControlLeft","pressed":true}"#,
            );
            handle_web_control_json(
                &gw,
                peer,
                r#"{"type":"mouse_btn","button":3,"pressed":true}"#,
            );
        }
        handle_web_control_json(
            &gw,
            &mut a,
            r#"{"type":"key","code":"AltLeft","pressed":true}"#,
        );
        input.keys.lock().unwrap().clear();
        input.buttons.lock().unwrap().clear();
        handle_web_control_json(
            &gw,
            &mut b,
            r#"{"type":"special_key","action":"ctrl_alt_del"}"#,
        );
        assert_eq!(*input.keys.lock().unwrap(), [(0x4c, true), (0x4c, false)]);
        input.keys.lock().unwrap().clear();
        // Older browsers may send the mode change before any key-up.
        for _ in 0..2 {
            handle_web_control_json(&gw, &mut a, r#"{"type":"view_only","enabled":true}"#);
        }
        handle_web_control_json(
            &gw,
            &mut a,
            r#"{"type":"key","code":"AltLeft","pressed":false}"#,
        );
        handle_web_control_json(&gw, &mut a, r#"{"type":"special_key","action":"esc"}"#);
        assert_eq!(*input.keys.lock().unwrap(), [(0xe2, false)]);
        assert!(input.buttons.lock().unwrap().is_empty());
        handle_web_control_json(&gw, &mut b, r#"{"type":"view_only","enabled":true}"#);
        assert_eq!(*input.keys.lock().unwrap(), [(0xe2, false), (0xe0, false)]);
        assert_eq!(
            *input.buttons.lock().unwrap(),
            [(MouseButton::Right, false)]
        );
        handle_web_control_json(&gw, &mut b, r#"{"type":"view_only","enabled":false}"#);
        handle_web_control_json(
            &gw,
            &mut b,
            r#"{"type":"key","code":"AltLeft","pressed":true}"#,
        );
        drop(b);
        assert!(
            input
                .keys
                .lock()
                .unwrap()
                .ends_with(&[(0xe2, true), (0xe2, false)])
        );
    }

    #[tokio::test]
    async fn web_control_json_enforces_view_only_traversal_defense_and_sha256_file_upload() {
        let dir =
            std::env::temp_dir().join(format!("prismlink-web-ctrl-test-{}", rand::random::<u32>()));
        std::fs::create_dir_all(&dir).unwrap();
        let host_id = IdentityKeypair::generate().node_id();
        let pairing = Arc::new(Mutex::new(PairingManager::new(
            host_id,
            false,
            TrustStore::new(),
        )));
        let input = Arc::new(RecordingInput::new());
        let gw = Str0mWebRtcGateway::new(
            "WebCtrlHost".to_owned(),
            "linux",
            Arc::new(TestPatternPipelineFactory::default()),
            input.clone(),
            None,
            None,
            pairing,
        )
        .with_file_save_dir(dir.clone());

        let mut peer_state = WebPeerState::default();
        // View-only blocks mouse input AND file uploads (Phase 10A security closure)
        handle_web_control_json_async(
            &gw,
            &mut peer_state,
            r#"{"type":"view_only","enabled":true}"#,
        )
        .await;
        handle_web_control_json_async(
            &gw,
            &mut peer_state,
            r#"{"type":"mouse_rel","dx":99,"dy":88}"#,
        )
        .await;
        assert!(input.rel_moves.lock().unwrap().is_empty());

        let payload = b"hello prismlink phase7!";
        let digest = sha256_bytes(payload);
        let sha_hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        let offer = serde_json::json!({
            "type": "file_offer",
            "transfer_id": 42,
            "filename": "notes.txt",
            "total_bytes": payload.len(),
            "sha256_hex": sha_hex,
        })
        .to_string();
        let blocked_in_vo = handle_web_control_json_async(&gw, &mut peer_state, &offer).await;
        assert!(
            blocked_in_vo[0].contains(r#""accepted":false"#),
            "file_offer must be blocked while view_only is active"
        );

        // Disable view-only before testing traversal & valid upload
        handle_web_control_json_async(
            &gw,
            &mut peer_state,
            r#"{"type":"view_only","enabled":false}"#,
        )
        .await;

        // Path traversal rejected
        let bad_offer = r#"{"type":"file_offer","transfer_id":1,"filename":"../../etc/passwd","total_bytes":5,"sha256_hex":"0000000000000000000000000000000000000000000000000000000000000000"}"#;
        let replies = handle_web_control_json_async(&gw, &mut peer_state, bad_offer).await;
        assert_eq!(replies.len(), 1);
        assert!(replies[0].contains(r#""accepted":false"#));

        // Valid upload with exact SHA-256 succeeds and atomically renames
        let r1 = handle_web_control_json_async(&gw, &mut peer_state, &offer).await;
        assert!(r1[0].contains(r#""accepted":true"#));

        // Base64 of "hello prismlink phase7!" = "aGVsbG8gcHJpc21saW5rIHBoYXNlNyE="
        let chunk = serde_json::json!({
            "type": "file_chunk",
            "transfer_id": 42,
            "offset": 0,
            "data_b64": "aGVsbG8gcHJpc21saW5rIHBoYXNlNyE=",
            "is_last": true,
        })
        .to_string();
        let r2 = handle_web_control_json_async(&gw, &mut peer_state, &chunk).await;
        assert!(
            r2[0].contains(r#""ok":true"#),
            "expected ok:true, got {:?}",
            r2
        );
        assert_eq!(std::fs::read(dir.join("notes.txt")).unwrap(), payload);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn strip_leading_av1_temporal_delimiter_exposes_sequence_header_for_str0m() {
        // libsvtav1 prepends OBU_TEMPORAL_DELIMITER (type=2, has_size=1 -> 0x12, size=0x00)
        // before OBU_SEQUENCE_HEADER (type=1 -> 0x0a). AOM AV1 RTP §5 forbids TD OBUs in RTP
        // payloads and str0m requires obus[0] == SequenceHeader to set the RTP keyframe N bit.
        let kf_with_td = [0x12u8, 0x00, 0x0a, 0x0b, 0x00, 0x00, 0x00];
        assert_eq!(
            strip_leading_av1_temporal_delimiter(&kf_with_td),
            &[0x0a, 0x0b, 0x00, 0x00, 0x00]
        );
        // Multiple leading TDs and non-TD passthrough
        let double_td = [0x12u8, 0x00, 0x12, 0x00, 0x32, 0x01, 0xff];
        assert_eq!(
            strip_leading_av1_temporal_delimiter(&double_td),
            &[0x32, 0x01, 0xff]
        );
        let no_td = [0x0au8, 0x04, 0x01, 0x02];
        assert_eq!(strip_leading_av1_temporal_delimiter(&no_td), &no_td);
        assert_eq!(strip_leading_av1_temporal_delimiter(&[]), &[] as &[u8]);
    }

    #[test]
    fn parse_hex_32_rejects_multibyte_utf8_and_peer_slot_guard_recovers_on_drop() {
        // 64 bytes of multi-byte UTF-8 MUST return None without panicking on slice boundary (R2-H1)
        let utf8_64_bytes = "中".repeat(21) + "a"; // 21*3 + 1 = 64 bytes!
        assert_eq!(utf8_64_bytes.len(), 64);
        assert!(parse_hex_32(&utf8_64_bytes).is_none());

        // Valid 64 ASCII hex chars parse cleanly
        let ok_hex = "0123456789abcdef".repeat(4);
        assert!(parse_hex_32(&ok_hex).is_some());

        // PeerSlotGuard decrements active_peers even on early drop (R2-H1)
        let host_id = IdentityKeypair::generate().node_id();
        let pairing = Arc::new(Mutex::new(PairingManager::new(
            host_id,
            false,
            TrustStore::new(),
        )));
        let gw = Str0mWebRtcGateway::new(
            "GuardHost".to_owned(),
            "linux",
            Arc::new(TestPatternPipelineFactory::default()),
            Arc::new(RecordingInput::new()),
            None,
            None,
            pairing,
        );
        gw.active_peers.fetch_add(1, Ordering::AcqRel);
        assert_eq!(gw.active_peer_count(), 1);
        {
            let _guard = PeerSlotGuard {
                gw: gw.clone(),
                peer_id: 1,
                admin_session_id: None,
            };
        }
        assert_eq!(gw.active_peer_count(), 0);
    }

    #[derive(Default)]
    struct RecordingCamera {
        frames: std::sync::atomic::AtomicU64,
    }

    impl crate::VirtualCameraBackend for RecordingCamera {
        fn is_supported(&self) -> bool {
            true
        }
        fn status(&self) -> crate::VirtualCameraStatus {
            crate::VirtualCameraStatus::Ready {
                device_name: "TestCam".to_owned(),
            }
        }
        fn start(&self, _width: u32, _height: u32, _fps: u32) -> Result<(), HostError> {
            Ok(())
        }
        fn push_frame_i420(
            &self,
            _frame: &prismlink_media_common::CameraFrameI420,
        ) -> Result<(), HostError> {
            self.frames.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }
        fn stop(&self) {}
        fn frames_pushed(&self) -> u64 {
            self.frames.load(Ordering::Acquire)
        }
    }

    #[tokio::test]
    async fn web_offer_enforces_csrf_origin_media_type_and_https_for_password() {
        let host_id = IdentityKeypair::generate().node_id();
        let pairing = Arc::new(Mutex::new(PairingManager::new(
            host_id,
            false,
            TrustStore::new(),
        )));
        let gw = Str0mWebRtcGateway::new(
            "WebSecHost".to_owned(),
            "linux",
            Arc::new(TestPatternPipelineFactory::default()),
            Arc::new(RecordingInput::new()),
            None,
            None,
            pairing,
        );
        let running = gw
            .start_http_server("127.0.0.1:0".parse().unwrap(), None, None)
            .await
            .unwrap();

        let body = r#"{"pin":"123456","sdp":"v=0\r\n"}"#;
        // 1. M-1: Non-application/json simple-POST must return 415
        let req_ct = format!(
            "POST /api/webrtc/offer HTTP/1.1\r\nHost: localhost\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let (st, resp) = http_request(running.local_addr, &req_ct).await;
        assert_eq!(st, 415, "expected 415 for text/plain, got {st}: {resp}");
        assert!(resp.contains("unsupported_media_type"));

        // 2. M-1: Sec-Fetch-Site: cross-site must return 403
        let req_sfs = format!(
            "POST /api/webrtc/offer HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nSec-Fetch-Site: cross-site\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let (st, resp) = http_request(running.local_addr, &req_sfs).await;
        assert_eq!(st, 403, "expected 403 for cross-site, got {st}: {resp}");
        assert!(resp.contains("cross_site_rejected"));

        // 3. M-1: Mismatched Origin must return 403
        let req_org = format!(
            "POST /api/webrtc/offer HTTP/1.1\r\nHost: localhost\r\nOrigin: https://evil.example\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let (st, resp) = http_request(running.local_addr, &req_org).await;
        assert_eq!(
            st, 403,
            "expected 403 for mismatched origin, got {st}: {resp}"
        );
        assert!(resp.contains("origin_mismatch"));

        // 4. Unattended password over plain HTTP must be rejected with 403
        let pw_body = r#"{"unattended_password":"Phase11Password!","sdp":"v=0\r\n"}"#;
        let req_pw = format!(
            "POST /api/webrtc/offer HTTP/1.1\r\nHost: localhost\r\nOrigin: http://localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{pw_body}",
            pw_body.len()
        );
        let (st, resp) = http_request(running.local_addr, &req_pw).await;
        assert_eq!(
            st, 403,
            "expected 403 for HTTP password auth, got {st}: {resp}"
        );
        assert!(resp.contains("https_required_for_password"));

        running.stop();
    }

    struct RecordingClipboard {
        offers: Mutex<Vec<ClipboardOfferMeta>>,
        tx: tokio::sync::broadcast::Sender<ClipboardOfferMeta>,
    }

    impl RecordingClipboard {
        fn new() -> Self {
            let (tx, _) = tokio::sync::broadcast::channel(8);
            Self {
                offers: Mutex::new(Vec::new()),
                tx,
            }
        }
    }

    #[async_trait::async_trait]
    impl ClipboardBackend for RecordingClipboard {
        async fn advertise_remote_offer(
            &self,
            offer: ClipboardOfferMeta,
            _fetcher: Arc<dyn ClipboardLazyFetcher>,
        ) -> Result<(), HostError> {
            self.offers.lock().unwrap().push(offer);
            Ok(())
        }

        async fn read_local_mime(&self, _mime_type: &str) -> Result<Bytes, HostError> {
            Ok(Bytes::new())
        }

        fn subscribe_local_changes(&self) -> tokio::sync::broadcast::Receiver<ClipboardOfferMeta> {
            self.tx.subscribe()
        }
    }

    #[tokio::test]
    async fn web_control_enforces_camera_bounds_view_only_and_clipboard_policy() {
        let host_id = IdentityKeypair::generate().node_id();
        let pairing = Arc::new(Mutex::new(PairingManager::new(
            host_id,
            false,
            TrustStore::new(),
        )));
        let cam = Arc::new(RecordingCamera::default());
        let cb = Arc::new(RecordingClipboard::new());
        let settings = PersistedHostSettings {
            virtual_camera_enabled: true,
            clipboard_enabled: false,
            host_name: "CamPolicyHost".to_owned(),
            ..PersistedHostSettings::default()
        };
        let settings_cell = Arc::new(RwLock::new(settings));
        let settings_clone = settings_cell.clone();

        let gw = Str0mWebRtcGateway::new(
            "CamPolicyHost".to_owned(),
            "linux",
            Arc::new(TestPatternPipelineFactory::default()),
            Arc::new(RecordingInput::new()),
            None,
            Some(cb.clone()),
            pairing,
        )
        .with_settings_provider(Arc::new(move || settings_clone.read().unwrap().clone()));
        *gw.virtual_camera.write().unwrap() = cam.clone();

        let mut peer_state = WebPeerState::default();
        // Start camera via valid camera_config message
        let st_on = handle_web_control_json(
            &gw,
            &mut peer_state,
            r#"{"type":"camera_config","enabled":true,"width":160,"height":120,"fps":30}"#,
        );
        assert!(st_on[0].contains(r#""active":true"#));

        // C-3: Oversized (>3840) and odd (15) camera dimensions must be ignored cleanly
        let bad_w = serde_json::json!({
            "type": "camera_frame",
            "width": 3842,
            "height": 16,
            "data_b64": "AAAA",
        })
        .to_string();
        let bad_h_odd = serde_json::json!({
            "type": "camera_frame",
            "width": 16,
            "height": 15,
            "data_b64": "AAAA",
        })
        .to_string();
        handle_web_control_json(&gw, &mut peer_state, &bad_w);
        handle_web_control_json(&gw, &mut peer_state, &bad_h_odd);
        assert_eq!(cam.frames_pushed(), 0);

        // Valid 16x16 I420 frame = 384 bytes -> "AAAA".repeat(128) base64 -> accepted!
        let valid_b64 = "AAAA".repeat(128);
        let good_frame = serde_json::json!({
            "type": "camera_frame",
            "width": 16,
            "height": 16,
            "data_b64": valid_b64,
        })
        .to_string();
        handle_web_control_json(&gw, &mut peer_state, &good_frame);
        assert_eq!(cam.frames_pushed(), 1);

        // H-4: Engaging view_only must block subsequent camera_frame uplink
        handle_web_control_json(
            &gw,
            &mut peer_state,
            r#"{"type":"view_only","enabled":true}"#,
        );
        handle_web_control_json(&gw, &mut peer_state, &good_frame);
        assert_eq!(cam.frames_pushed(), 1);

        // H-1: Host clipboard_enabled=false and host_to_client both block clipboard injection
        handle_web_control_json(
            &gw,
            &mut peer_state,
            r#"{"type":"view_only","enabled":false}"#,
        );
        handle_web_control_json(
            &gw,
            &mut peer_state,
            r#"{"type":"clipboard","text":"blocked-by-policy"}"#,
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(cb.offers.lock().unwrap().is_empty());

        settings_cell.write().unwrap().clipboard_enabled = true;
        settings_cell.write().unwrap().clipboard_direction = "host_to_client".to_owned();
        handle_web_control_json(
            &gw,
            &mut peer_state,
            r#"{"type":"clipboard","text":"blocked-by-direction"}"#,
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(cb.offers.lock().unwrap().is_empty());

        // Enabling bidirectional clipboard accepts and delivers SHA-256 offer
        settings_cell.write().unwrap().clipboard_direction = "bidirectional".to_owned();
        handle_web_control_json(
            &gw,
            &mut peer_state,
            r#"{"type":"clipboard","text":"allowed-by-policy"}"#,
        );
        for _ in 0..20 {
            if !cb.offers.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(cb.offers.lock().unwrap().len(), 1);
        assert_eq!(
            cb.offers.lock().unwrap()[0].sha256_hash,
            sha256_bytes(b"allowed-by-policy")
        );

        // M-7: Host header validator must block DNS rebinding external domains while allowing LAN/TS/local
        assert!(is_allowed_http_host_header(
            "localhost:48991",
            "Workstation"
        ));
        assert!(is_allowed_http_host_header(
            "127.0.0.1:48991",
            "Workstation"
        ));
        assert!(is_allowed_http_host_header("[::1]:48991", "Workstation"));
        assert!(is_allowed_http_host_header(
            "192.168.1.50:48991",
            "Workstation"
        ));
        assert!(is_allowed_http_host_header(
            "my-pc.tail1234.ts.net:48991",
            "Workstation"
        ));
        assert!(is_allowed_http_host_header(
            "workstation.local:48991",
            "Workstation"
        ));
        assert!(is_allowed_http_host_header(
            "Workstation:48991",
            "Workstation"
        ));
        assert!(
            !is_allowed_http_host_header("evil.attacker.com:48991", "Workstation"),
            "external DNS-rebinding Host header MUST be rejected"
        );
        assert!(!is_allowed_http_host_header(
            "evil.ts.net.attacker.com:48991",
            "Workstation"
        ));
    }

    #[tokio::test]
    async fn webrtc_peer_registers_in_admin_active_sessions_and_cleans_up_on_stop() {
        struct TestAudio;
        impl crate::AudioBackend for TestAudio {
            fn start_system_capture(
                &self,
                _config: prismlink_media_common::AudioCaptureConfig,
                _pcm_tx: crossbeam_channel::Sender<prismlink_media_common::AudioPcmFrame>,
            ) -> Result<Box<dyn crate::AudioStreamHandle>, HostError> {
                Err(HostError::Unsupported("test".into()))
            }
            fn start_virtual_mic(
                &self,
                _config: prismlink_media_common::VirtualMicConfig,
                _pcm_rx: crossbeam_channel::Receiver<prismlink_media_common::AudioPcmFrame>,
            ) -> Result<Box<dyn crate::AudioStreamHandle>, HostError> {
                Err(HostError::Unsupported("test".into()))
            }
            fn check_virtual_mic_readiness(&self) -> crate::VirtualMicStatus {
                crate::VirtualMicStatus::MissingDriver {
                    guidance: "test".into(),
                }
            }
        }
        struct TestVd;
        impl crate::VirtualDisplayBackend for TestVd {
            fn is_supported(&self) -> bool {
                false
            }
            fn create_virtual_display(
                &self,
                _spec: crate::VirtualDisplaySpec,
            ) -> Result<crate::CreatedVirtualDisplay, HostError> {
                Err(HostError::Unsupported("test".into()))
            }
            fn destroy_virtual_display(&self, _display_id: u32) -> Result<(), HostError> {
                Ok(())
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "prismlink-web-admin-test-{}",
            rand::random::<u32>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let host_id = IdentityKeypair::generate().node_id();
        let pairing = Arc::new(Mutex::new(PairingManager::new(
            host_id,
            false,
            TrustStore::new(),
        )));
        let pin = pairing.lock().unwrap().issue_pin(Instant::now()).pin;
        let (shutdown_tx, _) = tokio::sync::watch::channel(false);
        let input = Arc::new(RecordingInput::new());
        let admin_state = crate::admin_http::build_admin_state(
            host_id,
            "linux",
            48989,
            48990,
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            dir.join("authorized_clients.toml"),
            dir.join("host.toml"),
            dir.join("admin_session.json"),
            PersistedHostSettings::default(),
            pairing.clone(),
            Arc::new(TestPatternPipelineFactory::default()),
            input.clone(),
            Arc::new(TestAudio),
            false,
            None,
            Arc::new(TestVd),
            Arc::new(crate::NoopVirtualCameraBackend),
            vec![],
            None,
            None,
            Arc::new(crate::admin_http::DynamicWebRtcProxy::new(None)),
            shutdown_tx,
        );
        let admin_handle = crate::HostAdminHandle::new(admin_state.clone());
        let gw = Str0mWebRtcGateway::new(
            "AdminWebHost".to_owned(),
            "linux",
            Arc::new(TestPatternPipelineFactory::default()),
            input.clone(),
            None,
            None,
            pairing,
        )
        .with_admin_state(Arc::downgrade(&admin_state));

        let running = gw
            .start_http_server("127.0.0.1:0".parse().unwrap(), None, None)
            .await
            .unwrap();

        ensure_str0m_crypto();
        let client_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let client_addr = client_udp.local_addr().unwrap();
        let mut client_rtc = Rtc::builder()
            .clear_codecs()
            .enable_h264(true)
            .build(Instant::now());
        client_rtc.add_local_candidate(Candidate::host(client_addr, "udp").unwrap());
        let mut changes = client_rtc.sdp_api();
        let _dc = changes.add_channel("prismlink-control".to_owned());
        let (offer, _pending) = changes.apply().unwrap();

        let req_json = serde_json::json!({
            "pin": pin,
            "sdp": offer.to_sdp_string(),
        })
        .to_string();
        let raw_http = format!(
            "POST /api/webrtc/offer HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{req_json}",
            req_json.len()
        );
        let (status, resp_body) = http_request(running.local_addr, &raw_http).await;
        assert_eq!(status, 200, "offer failed: {resp_body}");

        // Peer must immediately be registered inside admin_state.active_sessions with transport="webrtc-str0m"
        let sessions = admin_handle.active_sessions();
        assert_eq!(
            sessions.len(),
            1,
            "expected 1 active WebRTC session in /admin"
        );
        assert_eq!(sessions[0].transport, "webrtc-str0m");
        // Use the live admin registration with a stale browser permissions snapshot.
        let sid = sessions[0].session_id.parse().unwrap();
        let mut peer = WebPeerState::default();
        peer.admin_session_id = Some(sid);
        let key_down = r#"{"type":"key","code":"AltLeft","pressed":true}"#;
        let right_down = r#"{"type":"mouse_btn","button":3,"pressed":true}"#;
        let chord = r#"{"type":"special_key","action":"alt_f4"}"#;
        for msg in [
            key_down,
            right_down,
            chord,
            r#"{"type":"view_only","enabled":true}"#,
            r#"{"type":"view_only","enabled":false}"#,
        ] {
            handle_web_control_json(&gw, &mut peer, msg);
        }
        assert_eq!(
            *input.keys.lock().unwrap(),
            [(0xe2, true), (0x3d, true), (0x3d, false), (0xe2, false)]
        );
        assert_eq!(
            *input.buttons.lock().unwrap(),
            [(MouseButton::Right, true), (MouseButton::Right, false)]
        );
        assert!(admin_state.control_arbiter.is_controller(sid));
        assert!(
            admin_handle
                .patch_session_permissions(
                    &sessions[0].session_id,
                    &serde_json::json!({"allow_keyboard_mouse":false})
                )
                .is_some()
        );
        input.keys.lock().unwrap().clear();
        input.buttons.lock().unwrap().clear();
        for msg in [key_down, right_down, chord] {
            handle_web_control_json(&gw, &mut peer, msg);
        }
        assert!(input.keys.lock().unwrap().is_empty());
        assert!(input.buttons.lock().unwrap().is_empty());
        assert!(gw.fallback_arbiter.get().is_none());
        // An unsupported receiver is rejected before the host touches the path.
        let error = admin_handle
            .send_file_to_active_session(dir.join("does-not-exist"), Some(&sessions[0].session_id))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Web clients must download"));

        // Kicking the WebRTC peer from /admin terminates its session cleanly
        assert!(admin_handle.disconnect_session(&sessions[0].session_id));
        for _ in 0..40 {
            if admin_handle.active_sessions().is_empty() && gw.active_peer_count() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(admin_handle.active_sessions().is_empty());
        assert_eq!(gw.active_peer_count(), 0);
        running.stop();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
