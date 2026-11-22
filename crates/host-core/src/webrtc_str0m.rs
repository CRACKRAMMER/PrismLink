use std::collections::{HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Once, RwLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use prismlink_media_common::{
    AudioCaptureConfig, AudioChannelLayout, AudioPcmFrame, CameraFrameI420, ChromaSubsampling,
    ClipboardFormatMeta, ClipboardOfferMeta, ColorSpace, EncodedPacket, IncomingFileReceiver,
    MouseButton, OpusAudioDecoder, OpusAudioEncoder, StreamVideoConfig, VideoCodec,
    VirtualMicConfig, sha256_bytes,
};
use serde::{Deserialize, Serialize};
use str0m::change::SdpOffer;
use str0m::format::Codec;
use str0m::media::{Frequency, MediaKind, MediaTime, Mid};
use str0m::net::{Protocol, Receive};
use str0m::{Candidate, Event, Input, Output, Rtc};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::broadcast;
use tracing::{debug, info, warn};

use crate::{
    AudioBackend, AudioStreamHandle, ClipboardBackend, ClipboardLazyFetcher, HostError,
    InputInjector, MediaThreadHandle, NoopVirtualCameraBackend, PairingManager,
    VideoPipelineFactory, VirtualCameraBackend, WebRtcGatewayHook, default_host_files_dir,
    spawn_video_media_thread,
};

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

/// Sliding-window per-IP PIN brute-force rate limiter (`429 Too Many Requests` after 5 failures / 60s).
#[derive(Debug, Default)]
pub struct PinRateLimiter {
    failures: HashMap<IpAddr, VecDeque<Instant>>,
}

impl PinRateLimiter {
    pub const MAX_FAILURES_PER_WINDOW: usize = 5;
    pub const WINDOW: Duration = Duration::from_secs(60);

    pub fn is_blocked(&mut self, ip: IpAddr, now: Instant) -> bool {
        let Some(entries) = self.failures.get_mut(&ip) else {
            return false;
        };
        while let Some(&ts) = entries.front() {
            if now.duration_since(ts) > Self::WINDOW {
                entries.pop_front();
            } else {
                break;
            }
        }
        entries.len() >= Self::MAX_FAILURES_PER_WINDOW
    }

    pub fn record_failure(&mut self, ip: IpAddr, now: Instant) {
        let entries = self.failures.entry(ip).or_default();
        while let Some(&ts) = entries.front() {
            if now.duration_since(ts) > Self::WINDOW {
                entries.pop_front();
            } else {
                break;
            }
        }
        entries.push_back(now);
    }

    pub fn record_success(&mut self, ip: IpAddr) {
        self.failures.remove(&ip);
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

/// Built-in sans-I/O `str0m` WebRTC gateway + embedded Vite UI server.
///
/// Reuses hardware-encoded packets when a native client is active, and seamlessly spins up
/// an on-demand capture/encode loop when browser peers connect standalone.
pub struct Str0mWebRtcGateway {
    host_name: String,
    platform_os: String,
    video_factory: Arc<dyn VideoPipelineFactory>,
    input: Arc<dyn InputInjector>,
    audio: Option<Arc<dyn AudioBackend>>,
    clipboard: Option<Arc<dyn ClipboardBackend>>,
    virtual_camera: RwLock<Arc<dyn VirtualCameraBackend>>,
    file_save_dir: RwLock<PathBuf>,
    pairing: Arc<Mutex<PairingManager>>,
    video_tx: broadcast::Sender<EncodedPacket>,
    audio_tx: broadcast::Sender<BroadcastAudioChunk>,
    clipboard_out_tx: broadcast::Sender<String>,
    active_peers: AtomicUsize,
    native_stream_active: AtomicBool,
    idr_requested: AtomicBool,
    standalone_media: Mutex<Option<StandaloneMediaGuard>>,
    rate_limiter: Mutex<PinRateLimiter>,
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
        let (video_tx, _) = broadcast::channel(64);
        let (audio_tx, _) = broadcast::channel(128);
        let (clipboard_out_tx, _) = broadcast::channel(32);

        Arc::new(Self {
            host_name,
            platform_os: platform_os.to_owned(),
            video_factory,
            input,
            audio,
            clipboard,
            virtual_camera: RwLock::new(Arc::new(NoopVirtualCameraBackend)),
            file_save_dir: RwLock::new(default_host_files_dir()),
            pairing,
            video_tx,
            audio_tx,
            clipboard_out_tx,
            active_peers: AtomicUsize::new(0),
            native_stream_active: AtomicBool::new(false),
            idr_requested: AtomicBool::new(false),
            standalone_media: Mutex::new(None),
            rate_limiter: Mutex::new(PinRateLimiter::default()),
        })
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

    /// Ensure an on-demand standalone capture/encode pipeline is running when no native client is active.
    fn ensure_standalone_media_if_needed(
        &self,
        preferred_codec: VideoCodec,
        max_bitrate_kbps: u32,
    ) {
        if self.native_stream_active.load(Ordering::Acquire) {
            return;
        }
        let mut guard = self.standalone_media.lock().unwrap();
        if guard.is_some() {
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
                            while !stop_flag.load(Ordering::Acquire) {
                                match pcm_rx.recv_timeout(Duration::from_millis(50)) {
                                    Ok(frame) => {
                                        if let Ok(opus) = enc.encode_f32(&frame.samples) {
                                            let _ = tx.send(BroadcastAudioChunk {
                                                opus,
                                                timestamp_48k: frame.timestamp_48k,
                                            });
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
    }

    fn stop_standalone_media(&self) {
        if let Some(active) = self.standalone_media.lock().unwrap().take() {
            info!("Stopping standalone WebRTC media pipeline");
            active.stop();
        }
    }

    fn request_keyframe_from_peer(&self) {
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

        // Forward Host local clipboard text changes to all active browser WebRTC DataChannels
        let clip_task = self.clipboard.as_ref().map(|cb| {
            let mut rx = cb.subscribe_local_changes();
            let cb_ref = cb.clone();
            let out_tx = self.clipboard_out_tx.clone();
            tokio::spawn(async move {
                while let Ok(offer) = rx.recv().await {
                    let has_text = offer.formats.iter().any(|f| {
                        f.mime_type == "text/plain;charset=utf-8" || f.mime_type == "text/plain"
                    });
                    if has_text
                        && let Ok(bytes) = cb_ref.read_local_mime("text/plain;charset=utf-8").await
                        && let Ok(text) = String::from_utf8(bytes.to_vec())
                    {
                        let _ = out_tx.send(text);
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
            loop {
                let (tcp, peer_addr) = match listener.accept().await {
                    Ok(pair) => pair,
                    Err(e) => {
                        warn!(error = %e, "WebRTC HTTP accept failed");
                        continue;
                    }
                };
                let gw_conn = gw.clone();
                let tls_conn = tls_acceptor.clone();
                tokio::spawn(async move {
                    if let Some(acceptor) = tls_conn {
                        match acceptor.accept(tcp).await {
                            Ok(tls_stream) => {
                                handle_http_connection(gw_conn, tls_stream, peer_addr).await;
                            }
                            Err(e) => {
                                debug!(%peer_addr, error = %e, "Web HTTPS handshake failed");
                            }
                        }
                    } else {
                        handle_http_connection(gw_conn, tcp, peer_addr).await;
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
        req: WebRtcOfferRequest,
    ) -> Result<(u16, String), (u16, String)> {
        let now = Instant::now();
        {
            let mut rl = self.rate_limiter.lock().unwrap();
            if rl.is_blocked(peer_ip, now) {
                return Err((
                    429,
                    r#"{"error":"too_many_attempts","retry_after_secs":60}"#.to_owned(),
                ));
            }
        }

        let pin_ok = self.pairing.lock().unwrap().verify_web_pin(now, &req.pin);
        if !pin_ok {
            self.rate_limiter
                .lock()
                .unwrap()
                .record_failure(peer_ip, now);
            return Err((401, r#"{"error":"invalid_or_expired_pin"}"#.to_owned()));
        }
        self.rate_limiter.lock().unwrap().record_success(peer_ip);

        let preferred_codec = match req.preferred_codec.as_deref() {
            Some("av1") => VideoCodec::Av1,
            _ => VideoCodec::H264,
        };
        let max_bitrate_kbps = req.max_bitrate_kbps.unwrap_or(20_000);

        // Bind an ephemeral UDP socket on 0.0.0.0:0 so both LAN/Tailscale peers AND local
        // browsers (which ignore 127.0.0.1 ICE candidates by default in Firefox) connect cleanly.
        let udp = UdpSocket::bind(SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0))
            .await
            .map_err(|e| (500, format!(r#"{{"error":"udp_bind:{e}"}}"#)))?;
        let udp_local = udp
            .local_addr()
            .map_err(|e| (500, format!(r#"{{"error":"udp_local_addr:{e}"}}"#)))?;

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

        let offer = SdpOffer::from_sdp_string(&req.sdp)
            .map_err(|e| (400, format!(r#"{{"error":"invalid_sdp_offer:{e}"}}"#)))?;
        let answer = rtc
            .sdp_api()
            .accept_offer(offer)
            .map_err(|e| (400, format!(r#"{{"error":"accept_offer:{e}"}}"#)))?;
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

        let prev_peers = self.active_peers.fetch_add(1, Ordering::AcqRel);
        let _ = prev_peers;

        let gw = Arc::clone(self);
        tokio::spawn(async move {
            run_str0m_peer_loop(
                gw.clone(),
                rtc,
                udp,
                udp_local,
                primary_non_loopback,
                negotiated_web_codec,
                max_bitrate_kbps,
            )
            .await;
            let remaining = gw.active_peers.fetch_sub(1, Ordering::AcqRel) - 1;
            if remaining == 0 {
                gw.stop_standalone_media();
            }
        });

        let codec_label = match negotiated_web_codec {
            VideoCodec::Av1 => "AV1",
            _ => "H264",
        };
        let body = serde_json::to_string(&WebRtcAnswerResponse {
            sdp: answer_sdp,
            codec: codec_label.to_owned(),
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
        if self.active_peers.load(Ordering::Acquire) > 0 {
            let _ = self.video_tx.send(packet.clone());
        }
    }

    fn publish_encoded_audio(&self, opus_payload: &[u8], timestamp_48k: u32) {
        if self.active_peers.load(Ordering::Acquire) > 0 {
            let _ = self.audio_tx.send(BroadcastAudioChunk {
                opus: Bytes::copy_from_slice(opus_payload),
                timestamp_48k,
            });
        }
    }

    fn set_native_stream_active(&self, active: bool) {
        self.native_stream_active.store(active, Ordering::Release);
        if active {
            // Native client owns the hardware GPU capture/encode loop; tear down standalone Web loop
            // so Web peers reuse the native EncodedPacket stream with zero duplication!
            self.stop_standalone_media();
        } else if self.active_peers.load(Ordering::Acquire) > 0 {
            // Native client disconnected while browser peers remain -> seamlessly spin up standalone loop
            self.ensure_standalone_media_if_needed(VideoCodec::H264, 20_000);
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
        self.gateway.stop_standalone_media();
    }
}

#[derive(Debug, Deserialize)]
struct WebRtcOfferRequest {
    pin: String,
    sdp: String,
    preferred_codec: Option<String>,
    max_bitrate_kbps: Option<u32>,
}

#[derive(Debug, Serialize)]
struct WebRtcAnswerResponse {
    sdp: String,
    codec: String,
}

#[derive(Debug, Serialize)]
struct WebStatusResponse {
    host_name: String,
    platform_os: String,
    codecs: Vec<String>,
    pin_required: bool,
    active_peers: usize,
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

async fn run_str0m_peer_loop(
    gw: Arc<Str0mWebRtcGateway>,
    mut rtc: Rtc,
    udp: UdpSocket,
    udp_local: SocketAddr,
    primary_non_loopback: SocketAddr,
    negotiated_web_codec: VideoCodec,
    max_bitrate_kbps: u32,
) {
    let mut video_rx = gw.video_tx.subscribe();
    let mut audio_rx = gw.audio_tx.subscribe();
    let mut clip_out_rx = gw.clipboard_out_tx.subscribe();

    let mut video_mid: Option<Mid> = None;
    let mut audio_mid: Option<Mid> = None;
    let mut control_cid: Option<str0m::channel::ChannelId> = None;

    // Optional browser uplink microphone -> Host virtual microphone
    let mut vmic_tx: Option<crossbeam_channel::Sender<AudioPcmFrame>> = None;
    let mut _vmic_handle: Option<Box<dyn AudioStreamHandle>> = None;
    let mut mic_decoder = OpusAudioDecoder::new(48_000, 1).ok();
    let mut peer_state = WebPeerState::default();

    let mut udp_buf = vec![0u8; 2048];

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
                        gw.ensure_standalone_media_if_needed(
                            negotiated_web_codec,
                            max_bitrate_kbps,
                        );
                        gw.request_keyframe_from_peer();
                    }
                    Event::MediaAdded(m) => match m.kind {
                        MediaKind::Video => {
                            if video_mid.is_none() {
                                video_mid = Some(m.mid);
                            }
                            gw.request_keyframe_from_peer();
                        }
                        MediaKind::Audio => {
                            if audio_mid.is_none() {
                                audio_mid = Some(m.mid);
                            }
                        }
                    },
                    Event::KeyframeRequest(_) => {
                        gw.request_keyframe_from_peer();
                    }
                    Event::ChannelOpen(cid, label) => {
                        info!(%label, "WebRTC control DataChannel open");
                        control_cid = Some(cid);
                    }
                    Event::ChannelData(cd) => {
                        if let Ok(text) = std::str::from_utf8(&cd.data) {
                            let replies = handle_web_control_json(&gw, &mut peer_state, text);
                            if !replies.is_empty()
                                && let Some(cid) = control_cid
                                && let Some(mut ch) = rtc.channel(cid)
                            {
                                for msg in replies {
                                    let _ = ch.write(false, msg.as_bytes());
                                }
                            }
                        }
                    }
                    Event::MediaData(md) => {
                        // Browser uplink Opus microphone audio -> Host virtual mic
                        if md.params.spec().codec == Codec::Opus
                            && let Some(dec) = &mut mic_decoder
                            && let Ok(pcm) = dec.decode_f32(&md.data, 2880)
                        {
                            if vmic_tx.is_none()
                                && let Some(audio_backend) = &gw.audio
                            {
                                let (tx, rx) = crossbeam_channel::bounded(16);
                                if let Ok(h) = audio_backend.start_virtual_mic(
                                    VirtualMicConfig {
                                        sample_rate_hz: 48_000,
                                        channels: 1,
                                        frame_duration_ms: 20,
                                        device_name: "PrismLink Virtual Microphone".to_owned(),
                                    },
                                    rx,
                                ) {
                                    vmic_tx = Some(tx);
                                    _vmic_handle = Some(h);
                                }
                            }
                            if let Some(tx) = &vmic_tx {
                                let _ = tx.try_send(AudioPcmFrame {
                                    timestamp_48k: md.time.numer() as u32,
                                    sample_rate_hz: 48_000,
                                    channels: 1,
                                    samples: pcm,
                                });
                            }
                        } else if md.params.spec().codec == Codec::H264 && peer_state.camera_active
                        {
                            // Browser uplink H.264 video track -> Host PipeWire virtual camera
                            let vcam = gw.virtual_camera.read().unwrap().clone();
                            let pts_us = md.time.numer().saturating_mul(1_000_000) / 90_000;
                            let _ = vcam.push_encoded_packet(VideoCodec::H264, &md.data, pts_us);
                        }
                    }
                    Event::Closed => {
                        info!("WebRTC browser peer closed");
                        if peer_state.camera_active {
                            gw.virtual_camera.read().unwrap().stop();
                        }
                        return;
                    }
                    _ => {}
                },
                Err(e) => {
                    warn!(error = %e, "str0m poll_output error");
                    if peer_state.camera_active {
                        gw.virtual_camera.read().unwrap().stop();
                    }
                    return;
                }
            }
        };

        if !rtc.is_alive() {
            return;
        }

        let sleep_dur = next_timeout
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(100));

        tokio::select! {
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
                if let Ok(pkt) = vid
                    && rtc.is_connected()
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
                if let Ok(text) = clip
                    && let Some(cid) = control_cid
                    && let Some(mut ch) = rtc.channel(cid)
                {
                    let msg = serde_json::json!({ "type": "clipboard", "text": text }).to_string();
                    let _ = ch.write(false, msg.as_bytes());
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

struct WebPeerState {
    view_only: bool,
    camera_active: bool,
    camera_width: u32,
    camera_height: u32,
    incoming_files: HashMap<u64, IncomingFileReceiver>,
}

impl Default for WebPeerState {
    fn default() -> Self {
        Self {
            view_only: false,
            camera_active: false,
            camera_width: 1280,
            camera_height: 720,
            incoming_files: HashMap::new(),
        }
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
    match kind {
        "view_only" => {
            state.view_only = val
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
        }
        "mouse_rel" if !state.view_only => {
            let dx = val.get("dx").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
            let dy = val.get("dy").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
            let _ = gw.input.move_mouse_relative(dx, dy);
        }
        "mouse_abs" if !state.view_only => {
            let x = val.get("x").and_then(|v| v.as_f64()).unwrap_or(0.5) as f32;
            let y = val.get("y").and_then(|v| v.as_f64()).unwrap_or(0.5) as f32;
            let _ = gw.input.move_mouse_absolute(x, y, 0);
        }
        "mouse_btn" if !state.view_only => {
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
            let _ = gw.input.mouse_button(btn, pressed);
        }
        "mouse_scroll" if !state.view_only => {
            let dx = val.get("dx").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
            let dy = val.get("dy").and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
            let _ = gw.input.mouse_scroll(dx, dy);
        }
        "key" if !state.view_only => {
            if let Some(code) = val.get("code").and_then(|v| v.as_str())
                && let Some(hid) = dom_code_to_hid_usage(code)
            {
                let pressed = val
                    .get("pressed")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let _ = gw.input.key_event(hid, pressed);
            }
        }
        "special_key" if !state.view_only => {
            let seq: &[u16] = match val.get("action").and_then(|v| v.as_str()).unwrap_or("") {
                "ctrl_alt_del" => &[0xE0, 0xE2, 0x4C],
                "alt_f4" => &[0xE2, 0x3D],
                "win_key" => &[0xE3],
                "esc" => &[0x29],
                _ => &[],
            };
            for &hid in seq {
                let _ = gw.input.key_event(hid, true);
            }
            for &hid in seq.iter().rev() {
                let _ = gw.input.key_event(hid, false);
            }
        }
        "asr_text" if !state.view_only => {
            if let Some(text) = val.get("text").and_then(|v| v.as_str())
                && !text.is_empty()
            {
                let _ = gw.input.inject_utf8_text(text);
            }
        }
        "reconfigure" => {
            let width = val.get("width").and_then(|v| v.as_u64()).map(|v| v as u32);
            let height = val.get("height").and_then(|v| v.as_u64()).map(|v| v as u32);
            let fps = val.get("fps").and_then(|v| v.as_u64()).map(|v| v as u32);
            let bitrate_kbps = val
                .get("bitrate_kbps")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32);
            gw.reconfigure_standalone_media(width, height, fps, bitrate_kbps);
        }
        "camera_config" => {
            let enabled = val
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let width = val
                .get("width")
                .and_then(|v| v.as_u64())
                .unwrap_or(1280)
                .clamp(160, 1920) as u32;
            let height = val
                .get("height")
                .and_then(|v| v.as_u64())
                .unwrap_or(720)
                .clamp(120, 1080) as u32;
            let fps = val
                .get("fps")
                .and_then(|v| v.as_u64())
                .unwrap_or(30)
                .clamp(5, 60) as u32;
            let vcam = gw.virtual_camera.read().unwrap().clone();
            if enabled {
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
                vcam.stop();
                state.camera_active = false;
                replies.push(
                    serde_json::json!({
                        "type": "camera_status",
                        "active": false,
                    })
                    .to_string(),
                );
            }
        }
        "camera_frame" if state.camera_active => {
            if let Some(b64) = val.get("data_b64").and_then(|v| v.as_str())
                && let Some(raw_bytes) = decode_base64(b64)
            {
                let width = val
                    .get("width")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(u64::from(state.camera_width)) as u32;
                let height = val
                    .get("height")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(u64::from(state.camera_height)) as u32;
                let fmt = val.get("format").and_then(|v| v.as_str()).unwrap_or("i420");
                let pts_us = val.get("pts_us").and_then(|v| v.as_u64()).unwrap_or(0);
                let vcam = gw.virtual_camera.read().unwrap().clone();
                if fmt == "h264" {
                    let _ = vcam.push_encoded_packet(VideoCodec::H264, &raw_bytes, pts_us);
                } else {
                    let expected = (width as usize * height as usize * 3) / 2;
                    if raw_bytes.len() == expected {
                        let y_len = width as usize * height as usize;
                        let uv_len = y_len / 4;
                        let frame = CameraFrameI420 {
                            width,
                            height,
                            pts_us,
                            y_plane: raw_bytes[..y_len].to_vec(),
                            u_plane: raw_bytes[y_len..y_len + uv_len].to_vec(),
                            v_plane: raw_bytes[y_len + uv_len..].to_vec(),
                        };
                        let _ = vcam.push_frame_i420(&frame);
                    }
                }
            }
        }
        "file_offer" => {
            let tid = val.get("transfer_id").and_then(|v| v.as_u64()).unwrap_or(0);
            let filename = val
                .get("filename")
                .and_then(|v| v.as_str())
                .unwrap_or("unnamed.bin");
            let total_bytes = val.get("total_bytes").and_then(|v| v.as_u64()).unwrap_or(0);
            let expected_sha = val
                .get("sha256_hex")
                .and_then(|v| v.as_str())
                .and_then(parse_hex_32)
                .unwrap_or([0u8; 32]);
            let save_dir = gw.file_save_dir.read().unwrap().clone();
            let max_bytes: u64 = 1024 * 1024 * 1024;
            match IncomingFileReceiver::create(
                tid,
                &save_dir,
                filename,
                total_bytes,
                expected_sha,
                max_bytes,
            ) {
                Ok(recv) => {
                    state.incoming_files.insert(tid, recv);
                    replies.push(
                        serde_json::json!({
                            "type": "file_accept",
                            "transfer_id": tid,
                            "accepted": true,
                            "max_rate_mbps": 20,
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
        }
        "file_chunk" => {
            let tid = val.get("transfer_id").and_then(|v| v.as_u64()).unwrap_or(0);
            let offset = val.get("offset").and_then(|v| v.as_u64()).unwrap_or(0);
            let is_last = val
                .get("is_last")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if let Some(b64) = val.get("data_b64").and_then(|v| v.as_str())
                && let Some(bytes) = decode_base64(b64)
                && let Some(recv) = state.incoming_files.get_mut(&tid)
            {
                if let Err(e) = recv.write_chunk(offset, &bytes) {
                    state.incoming_files.remove(&tid);
                    replies.push(
                        serde_json::json!({
                            "type": "file_complete",
                            "transfer_id": tid,
                            "ok": false,
                            "detail": e,
                        })
                        .to_string(),
                    );
                } else if is_last && let Some(finished) = state.incoming_files.remove(&tid) {
                    match finished.finish() {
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
        }
        "file_cancel" => {
            let tid = val.get("transfer_id").and_then(|v| v.as_u64()).unwrap_or(0);
            state.incoming_files.remove(&tid);
        }
        "clipboard" => {
            if let Some(text) = val.get("text").and_then(|v| v.as_str())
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
                let fetcher: Arc<dyn ClipboardLazyFetcher> =
                    Arc::new(InlineStaticClipboardFetcher { data: bytes });
                tokio::spawn(async move {
                    let _ = cb.advertise_remote_offer(meta, fetcher).await;
                });
            }
        }
        _ => {}
    }
    replies
}

fn parse_hex_32(hex: &str) -> Option<[u8; 32]> {
    let trimmed = hex.trim();
    if trimmed.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = u8::from_str_radix(&trimmed[i * 2..i * 2 + 2], 16).ok()?;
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
) where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut raw = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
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
    for line in lines {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = v.trim().parse().unwrap_or(0);
        }
    }
    if content_length > 256 * 1024 {
        let _ =
            write_http_response(&mut stream, 413, "text/plain", b"Payload Too Large", None).await;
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
            let payload = serde_json::to_vec(&WebStatusResponse {
                host_name: gw.host_name.clone(),
                platform_os: gw.platform_os.clone(),
                codecs,
                pin_required: true,
                active_peers: gw.active_peer_count(),
            })
            .unwrap_or_default();
            let _ = write_http_response(&mut stream, 200, "application/json", &payload, None).await;
        }
        ("POST", "/api/webrtc/offer") => match serde_json::from_slice::<WebRtcOfferRequest>(body) {
            Ok(offer_req) => match gw.accept_webrtc_offer(peer_addr.ip(), offer_req).await {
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
            },
            Err(e) => {
                let msg = format!(r#"{{"error":"bad_json:{e}"}}"#);
                let _ =
                    write_http_response(&mut stream, 400, "application/json", msg.as_bytes(), None)
                        .await;
            }
        },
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

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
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
        404 => "Not Found",
        405 => "Method Not Allowed",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        _ => "Internal Server Error",
    };
    let mut head = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n",
        body.len()
    );
    if let Some(h) = extra_header {
        head.push_str(h);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body).await?;
    stream.flush().await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TestPatternPipelineFactory, TrustStore};
    use prismlink_protocol::IdentityKeypair;

    struct RecordingInput {
        injected_texts: Mutex<Vec<String>>,
        rel_moves: Mutex<Vec<(f32, f32)>>,
    }

    impl RecordingInput {
        fn new() -> Self {
            Self {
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
        fn mouse_button(&self, _b: MouseButton, _p: bool) -> Result<(), HostError> {
            Ok(())
        }
        fn mouse_scroll(&self, _dx: f32, _dy: f32) -> Result<(), HostError> {
            Ok(())
        }
        fn key_event(&self, _hid: u16, _p: bool) -> Result<(), HostError> {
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

    #[test]
    fn web_control_json_enforces_view_only_traversal_defense_and_sha256_file_upload() {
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
        // View-only blocks mouse input
        handle_web_control_json(
            &gw,
            &mut peer_state,
            r#"{"type":"view_only","enabled":true}"#,
        );
        handle_web_control_json(
            &gw,
            &mut peer_state,
            r#"{"type":"mouse_rel","dx":99,"dy":88}"#,
        );
        assert!(input.rel_moves.lock().unwrap().is_empty());

        // Path traversal rejected
        let bad_offer = r#"{"type":"file_offer","transfer_id":1,"filename":"../../etc/passwd","total_bytes":5,"sha256_hex":"0000000000000000000000000000000000000000000000000000000000000000"}"#;
        let replies = handle_web_control_json(&gw, &mut peer_state, bad_offer);
        assert_eq!(replies.len(), 1);
        assert!(replies[0].contains(r#""accepted":false"#));

        // Valid upload with exact SHA-256 succeeds and atomically renames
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
        let r1 = handle_web_control_json(&gw, &mut peer_state, &offer);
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
        let r2 = handle_web_control_json(&gw, &mut peer_state, &chunk);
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
}
