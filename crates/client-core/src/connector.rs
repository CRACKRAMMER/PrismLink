use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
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
    encode_audio_datagram, encode_camera_uplink_chunks, encode_high_freq_batch, sha256_file,
};
use prismlink_net::{
    CandidateEndpoint, EndpointSource, LinkWarning, PathProber, PeerTrustPolicy,
    RECOMMENDED_UDP_BUF_BYTES, bind_tuned_udp_socket, build_tls13_client_config,
    export_udp_session_secrets, extract_peer_ed25519_identity, read_tcp_mux_frame,
    write_tcp_mux_frame,
};
use prismlink_protocol::proto::{
    self, AuthStatus, Capabilities, ClientAuthClaim, ClientHello, ControlEnvelope, HostHello,
    NegotiatedSession, VideoCodecCapability, client_auth_claim, control_envelope,
};
use prismlink_protocol::{
    ChannelId, DiscreteEventKind, DiscreteInputInnerHeader, DiscreteInputSender, IdentityKeypair,
    LinkProfile, LinkProfileKind, NodeId, PROTOCOL_VERSION, ReassembledVideoFrame, SessionRole,
    TcpMuxFrame, UdpCipherSession, UdpPacketType, VideoFecShard, outer_flags,
};
use prost::Message;
use rustls_pki_types::ServerName;
use tokio::io::AsyncReadExt;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_rustls::TlsConnector;
use tracing::{debug, info, warn};

use crate::client_settings::{ClipboardDirection, default_downloads_dir};
use crate::error::ClientError;
use crate::session::{MouseCoalescer, VideoReceiveEngine};
use crate::telemetry::TelemetryHudModel;

/// Connection options passed to `connect_to_host`.
#[derive(Debug, Clone)]
pub struct ConnectOptions {
    pub client_name: String,
    pub candidates: Vec<CandidateEndpoint>,
    pub expected_host_id: Option<NodeId>,
    pub pairing_pin: Option<String>,
    pub preset: ScenePreset,
    pub preferred_codec: VideoCodec,
    pub prefer_auto_codec: bool,
    pub target_width: u32,
    pub target_height: u32,
    pub target_fps: u32,
    pub bitrate_kbps: Option<u32>,
    pub preferred_audio_layout: AudioChannelLayout,
    pub prefer_hdr10: bool,
    pub prefer_yuv444: bool,
    pub mute_host_speakers: bool,
    pub abr_enabled: bool,
    pub enable_camera_uplink: bool,
    pub app_id: String,
    pub quit_app_on_disconnect: bool,
    pub clipboard_enabled: bool,
    pub clipboard_direction: ClipboardDirection,
    pub file_save_dir: PathBuf,
    pub file_max_mb: u32,
    pub file_rate_limit_mbps: u32,
}

impl ConnectOptions {
    pub fn direct_lan(tcp_addr: SocketAddr, udp_port: u16, preset: ScenePreset) -> Self {
        let udp_addr = SocketAddr::new(tcp_addr.ip(), udp_port);
        Self {
            client_name: "PrismLink-Desktop".into(),
            candidates: vec![CandidateEndpoint {
                source: EndpointSource::StaticManual,
                tcp_addr,
                udp_addr,
                tailscale_derp_region: None,
            }],
            expected_host_id: None,
            pairing_pin: None,
            preset,
            preferred_codec: VideoCodec::Hevc,
            prefer_auto_codec: true,
            target_width: 2560,
            target_height: 1440,
            target_fps: 120,
            bitrate_kbps: None,
            preferred_audio_layout: AudioChannelLayout::Stereo20,
            prefer_hdr10: false,
            prefer_yuv444: preset == ScenePreset::Studio444,
            mute_host_speakers: false,
            abr_enabled: true,
            enable_camera_uplink: false,
            app_id: "desktop".into(),
            quit_app_on_disconnect: false,
            clipboard_enabled: true,
            clipboard_direction: ClipboardDirection::Bidirectional,
            file_save_dir: default_downloads_dir(),
            file_max_mb: 1024,
            file_rate_limit_mbps: 20,
        }
    }
}

/// Real-time progress & completion events for bidirectional `ChannelId::FileTransfer`.
#[derive(Debug, Clone)]
pub enum ClientFileTransferEvent {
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
        rate_limit_mbps: u32,
    },
    CancelFileTransfer {
        transfer_id: u64,
    },
    RequestIdr {
        reason: String,
    },
    Reconfigure {
        preset: ScenePreset,
        video: StreamVideoConfig,
        audio: Option<AudioCaptureConfig>,
        mute_host_speakers: Option<bool>,
        abr_enabled: Option<bool>,
    },
    Disconnect,
}

/// Live client connection handle owned by `client-desktop` (or Android UniFFI).
///
/// Strictly decoupled from `libavcodec` / GPU rendering: exposes only platform-agnostic
/// `ReassembledVideoFrame` packets, decoded multi-channel `AudioPcmFrame`s, gamepad haptics,
/// anti-loop lazy clipboard events, bidirectional file transfer events, full-duplex WebRTC
/// AEC3/NS/AGC/HPF voice uplink, camera uplink, shared `TelemetryHudModel`, and non-blocking input APIs.
pub struct ActiveClientSession {
    pub host_id: NodeId,
    pub host_name: String,
    pub host_tcp_addr: SocketAddr,
    pub session_id: u64,
    pub link_profile: LinkProfile,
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
    pub power_result_rx: Receiver<ClientPowerResult>,
    pub telemetry: Arc<RwLock<TelemetryHudModel>>,
    audio_ref_tap: Arc<RwLock<Option<AudioReferenceTap>>>,
    voice_aec: Arc<Mutex<AdaptiveVoiceAec>>,
    voice_encoder: Mutex<Option<OpusAudioEncoder>>,
    voice_seq: std::sync::atomic::AtomicU16,
    voice_ts_48k: std::sync::atomic::AtomicU32,
    asr_seq: std::sync::atomic::AtomicU64,
    next_transfer_id: AtomicU64,
    camera_frame_seq: std::sync::atomic::AtomicU32,
    clipboard_engine: Arc<Mutex<ClipboardSyncEngine>>,
    audio_reconfig_tx: mpsc::UnboundedSender<(AudioChannelLayout, u16)>,
    cmd_tx: mpsc::UnboundedSender<ClientCommand>,
    shutdown_tx: watch::Sender<bool>,
}

impl ActiveClientSession {
    pub fn send_relative_mouse(&self, dx: i16, dy: i16) {
        let _ = self.cmd_tx.send(ClientCommand::RelativeMouse { dx, dy });
    }

    pub fn send_absolute_mouse(&self, norm_x: f32, norm_y: f32, display_id: u8) {
        let nx = (norm_x.clamp(0.0, 1.0) * 65535.0).round() as u16;
        let ny = (norm_y.clamp(0.0, 1.0) * 65535.0).round() as u16;
        let _ = self.cmd_tx.send(ClientCommand::AbsoluteMouse {
            norm_x_u16: nx,
            norm_y_u16: ny,
            display_id,
        });
    }

    pub fn send_scroll(&self, dx: i16, dy: i16) {
        let _ = self.cmd_tx.send(ClientCommand::MouseScroll { dx, dy });
    }

    pub fn send_discrete(&self, event: DiscreteEventKind) {
        let _ = self.cmd_tx.send(ClientCommand::Discrete(event));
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
        let _ = self.cmd_tx.send(ClientCommand::GamepadAnalog {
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
            .cmd_tx
            .send(ClientCommand::GamepadImu { slot, gyro, accel });
    }

    pub fn send_gamepad_buttons(&self, slot: u8, button_mask: u32) {
        self.send_discrete(DiscreteEventKind::GamepadButtons { slot, button_mask });
    }

    /// Install an extra downlink reference tap receiving decoded speaker PCM.
    pub fn set_audio_reference_tap(&self, tap: Option<AudioReferenceTap>) {
        *self.audio_ref_tap.write().unwrap() = tap;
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

    /// Fragment and enqueue a compressed H.264 camera uplink frame onto encrypted UDP `ChannelId::CameraUplink`.
    pub fn send_camera_h264_frame(&self, width: u32, height: u32, pts_us: u64, annexb_h264: &[u8]) {
        if annexb_h264.is_empty() {
            return;
        }
        let frame_id = self.camera_frame_seq.fetch_add(1, Ordering::Relaxed) + 1;
        for chunk in encode_camera_uplink_chunks(
            CAMERA_WIRE_CODEC_H264,
            frame_id,
            width as u16,
            height as u16,
            pts_us,
            annexb_h264,
        ) {
            let _ = self.cmd_tx.send(ClientCommand::CameraUplinkDatagram(chunk));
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
        for chunk in encode_camera_uplink_chunks(
            CAMERA_WIRE_CODEC_RAW_I420,
            frame_id,
            frame.width as u16,
            frame.height as u16,
            frame.pts_us,
            &raw,
        ) {
            let _ = self.cmd_tx.send(ClientCommand::CameraUplinkDatagram(chunk));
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
        let transfer_id = self.next_transfer_id.fetch_add(1, Ordering::Relaxed) + 1;
        let _ = self.cmd_tx.send(ClientCommand::SendFile {
            transfer_id,
            path,
            rate_limit_mbps: rate_limit_mbps.clamp(5, 100),
        });
        transfer_id
    }

    pub fn cancel_file_transfer(&self, transfer_id: u64) {
        let _ = self
            .cmd_tx
            .send(ClientCommand::CancelFileTransfer { transfer_id });
    }

    /// Push locally captured 48 kHz mono microphone samples through WebRTC AEC3 (aligned with
    /// downlink system audio) + 10ms mono Opus encoding -> encrypted UDP `ChannelId::VoiceUp`.
    pub fn push_mic_pcm_48k_mono(&self, near_mono_48k: &[f32]) {
        if near_mono_48k.is_empty() {
            return;
        }
        let clean_frames = self
            .voice_aec
            .lock()
            .unwrap()
            .process_near_end_48k(near_mono_48k);
        if clean_frames.is_empty() {
            return;
        }
        let mut enc_guard = self.voice_encoder.lock().unwrap();
        if enc_guard.is_none() {
            *enc_guard = OpusAudioEncoder::new(48_000, 1, 64, 10).ok();
        }
        let Some(enc) = enc_guard.as_mut() else {
            return;
        };
        for frame in clean_frames {
            let seq = self
                .voice_seq
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                .wrapping_add(1);
            let ts = self
                .voice_ts_48k
                .fetch_add(480, std::sync::atomic::Ordering::Relaxed);
            let peak = frame.iter().fold(0.0f32, |m, &s| m.max(s.abs()));
            let pkt = if peak < 1e-5 {
                EncodedAudioPacket {
                    seq,
                    timestamp_48k: ts,
                    dtx_silence: true,
                    opus_payload: Bytes::new(),
                }
            } else if let Ok(opus_payload) = enc.encode_f32(&frame) {
                EncodedAudioPacket {
                    seq,
                    timestamp_48k: ts,
                    dtx_silence: false,
                    opus_payload,
                }
            } else {
                continue;
            };
            let datagram = encode_audio_datagram(ChannelId::VoiceUp, &pkt);
            let _ = self
                .cmd_tx
                .send(ClientCommand::VoiceOpusDatagram(Bytes::from(datagram)));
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

    /// Notify the Host of a local clipboard change (strictly gated by SHA-256 + 500ms anti-loop lock).
    /// Returns `true` if a new lightweight offer was broadcast, `false` if suppressed to prevent loops.
    pub fn offer_local_clipboard(
        &self,
        sha256_hash: [u8; 32],
        formats: Vec<ClipboardFormatMeta>,
    ) -> bool {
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
        let _ = self.cmd_tx.send(ClientCommand::ClipboardFetchRequest {
            offer_id,
            mime_type: mime_type.into(),
            max_bytes: 32 * 1024 * 1024,
        });
    }

    /// Respond to a `ClientClipboardEvent::RemoteFetchRequest` with local clipboard bytes (rate-limited <= 2 MiB/s).
    pub fn send_local_clipboard_data(
        &self,
        offer_id: u64,
        mime_type: impl Into<String>,
        data: Bytes,
    ) {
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
            reason: reason.into(),
        });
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

    pub fn reconfigure_stream(
        &self,
        preset: ScenePreset,
        mut video: StreamVideoConfig,
        audio: Option<AudioCaptureConfig>,
    ) {
        clamp_video_cfg_to_negotiated(&self.negotiated, &mut video);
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
        let mut video = preset.build_video_config(cur.display_id, &self.link_profile);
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
        let frame_ms = if self.link_profile.kind == LinkProfileKind::LanDirect {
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
        };
        self.reconfigure_stream(ScenePreset::FpsEsports, cur_video, Some(audio));
    }

    pub fn disconnect(&self) {
        let _ = self.cmd_tx.send(ClientCommand::Disconnect);
        let _ = self.shutdown_tx.send(true);
    }
}

/// Outcome of `connect_to_host`: either an active streaming session or an explicit PIN challenge.
pub enum ConnectOutcome {
    Connected(Box<ActiveClientSession>),
    PinRequired {
        host_id: NodeId,
        host_name: String,
        host_fingerprint: String,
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
    if options.candidates.is_empty() {
        return Err(ClientError::Net(
            prismlink_net::NetError::NoReachableEndpoint,
        ));
    }

    // Step 1: Happy Eyeballs probe (falls back gracefully to first candidate if UDP probe timed out)
    let prober = PathProber::new(Duration::from_millis(350));
    let (target_ep, link_profile, link_warning, probed_rtt_ms) =
        match prober.probe_and_select(&options.candidates).await {
            Ok(sel) => (
                sel.winner.endpoint,
                sel.winner.resolved_profile,
                sel.winner.warning,
                sel.winner.rtt_avg.as_secs_f32() * 1000.0,
            ),
            Err(_) => (
                options.candidates[0].clone(),
                LinkProfile::lan_direct(),
                None,
                1.0,
            ),
        };

    // Step 2: TLS 1.3 TCP mutual Ed25519 connection
    let policy = match options.expected_host_id {
        Some(id) => PeerTrustPolicy::Pinned(id),
        None => PeerTrustPolicy::TofuOrAppAuth,
    };
    let tls_cfg = build_tls13_client_config(client_identity, policy)?;
    let connector = TlsConnector::from(tls_cfg);

    let tcp = TcpStream::connect(target_ep.tcp_addr)
        .await
        .map_err(prismlink_net::NetError::from)?;
    let _ = tcp.set_nodelay(true);

    let server_name = ServerName::try_from("localhost")
        .map_err(|e| ClientError::Net(prismlink_net::NetError::Tls(e.to_string())))?;
    let tls = connector
        .connect(server_name, tcp)
        .await
        .map_err(|e| ClientError::Net(prismlink_net::NetError::Tls(e.to_string())))?;

    let (host_node_id, secrets) = {
        let (_io, conn) = tls.get_ref();
        let certs = conn.peer_certificates().ok_or_else(|| {
            ClientError::Net(prismlink_net::NetError::Certificate(
                "missing host Ed25519 certificate".into(),
            ))
        })?;
        let (_pk, host_id) = extract_peer_ed25519_identity(&certs[0])?;
        let secrets = export_udp_session_secrets(conn)?;
        (host_id, secrets)
    };

    let (mut tcp_rx, mut tcp_tx) = tokio::io::split(tls);

    // Step 3: Send Protobuf ClientHello
    let auth_method = if let Some(pin) = &options.pairing_pin {
        client_auth_claim::Method::PairingPin(pin.clone())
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
    };

    write_tcp_mux_frame(
        &mut tcp_tx,
        &TcpMuxFrame::new(
            ChannelId::ControlSignaling,
            Bytes::from(client_hello.encode_to_vec()),
        ),
    )
    .await?;

    // Step 4: Read HostHello
    let resp_frame = read_tcp_mux_frame(&mut tcp_rx).await?;
    let host_hello = HostHello::decode(resp_frame.payload.as_ref())
        .map_err(prismlink_protocol::ProtocolError::from)?;

    let auth_status = AuthStatus::try_from(host_hello.auth_status).unwrap_or(AuthStatus::Rejected);
    match auth_status {
        AuthStatus::Accepted => {}
        AuthStatus::PinRequired => {
            return Ok(ConnectOutcome::PinRequired {
                host_id: host_node_id,
                host_name: host_hello.host_name,
                host_fingerprint: host_node_id.short_fingerprint(),
            });
        }
        AuthStatus::PinInvalid => {
            return Err(ClientError::AuthRejected(
                "invalid or expired pairing PIN".into(),
            ));
        }
        _ => {
            return Err(ClientError::AuthRejected(host_hello.auth_message));
        }
    }

    let negotiated = host_hello.session.ok_or_else(|| {
        ClientError::AuthRejected("missing NegotiatedSession in HostHello".into())
    })?;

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
    let host_udp_addr = SocketAddr::new(target_ep.tcp_addr.ip(), negotiated.host_udp_port as u16);

    // Step 5: Bind tuned 4–8MB UDP socket and punch NAT with EncryptedKeepalive
    let bind_addr: SocketAddr = match host_udp_addr {
        SocketAddr::V4(_) => "0.0.0.0:0".parse().unwrap(),
        SocketAddr::V6(_) => "[::]:0".parse().unwrap(),
    };
    let (udp_sock, _buf_report) = bind_tuned_udp_socket(bind_addr, RECOMMENDED_UDP_BUF_BYTES)?;
    let udp_sock = Arc::new(udp_sock);

    let cipher = Arc::new(Mutex::new(UdpCipherSession::new(
        SessionRole::Client,
        &secrets,
        &link_profile,
    )));

    // Register client UDP port on Host via authenticated EncryptedKeepalive
    {
        let (_, ping_wire) = cipher.lock().unwrap().seal_packet(
            UdpPacketType::EncryptedKeepalive,
            outer_flags::PATH_MIGRATION,
            &[],
        )?;
        udp_sock
            .send_to(&ping_wire, host_udp_addr)
            .await
            .map_err(prismlink_net::NetError::from)?;
    }

    // Step 6: Build StartStreamRequest aligned with negotiated capabilities (strict hw_444 / sw_444 honesty)
    let mut video_cfg = options.preset.build_video_config(0, &link_profile);
    video_cfg.width = options.target_width;
    video_cfg.height = options.target_height;
    video_cfg.fps = options.target_fps;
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
    let (audio_tx, audio_rx) = crossbeam_channel::bounded::<AudioPcmFrame>(24);
    let (haptics_tx, haptics_rx) = crossbeam_channel::bounded::<GamepadHapticsEvent>(32);
    let (clipboard_tx, clipboard_rx) = crossbeam_channel::bounded::<ClientClipboardEvent>(64);
    let (file_event_tx, file_event_rx) = crossbeam_channel::bounded::<ClientFileTransferEvent>(128);
    let (power_result_tx, power_result_rx) = crossbeam_channel::bounded::<ClientPowerResult>(16);
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<ClientCommand>();
    let client_file_save_dir = options.file_save_dir.clone();
    let client_file_max_bytes = u64::from(options.file_max_mb.max(1)) * 1024 * 1024;
    let client_file_rate_limit = options.file_rate_limit_mbps.clamp(5, 100);
    let (audio_reconfig_tx, mut audio_reconfig_rx) =
        mpsc::unbounded_channel::<(AudioChannelLayout, u16)>();
    let (pli_tx, mut pli_rx) = mpsc::channel::<String>(16);
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let audio_ref_tap: Arc<RwLock<Option<AudioReferenceTap>>> = Arc::new(RwLock::new(None));
    let voice_aec = Arc::new(Mutex::new(AdaptiveVoiceAec::new(48_000)));
    let clipboard_engine = Arc::new(Mutex::new(ClipboardSyncEngine::new()));
    let active_video_config = Arc::new(RwLock::new(video_cfg.clone()));
    let active_audio_layout = Arc::new(RwLock::new(audio_layout));

    let telemetry = Arc::new(RwLock::new(TelemetryHudModel::new(
        link_profile.kind,
        link_profile.max_udp_payload_bytes,
    )));
    {
        let mut t = telemetry.write().unwrap();
        t.derp_region = link_profile.derp_region.clone();
        t.waterfall.network_rtt_ms = probed_rtt_ms;
    }

    let discrete_tx = Arc::new(Mutex::new(DiscreteInputSender::new()));

    // Background UDP Rx task: RFC 6479 replay + AES-128-GCM + RS-FEC video + Opus audio + Haptics + SACK
    let rx_udp = udp_sock.clone();
    let rx_cipher = cipher.clone();
    let rx_telemetry = telemetry.clone();
    let rx_discrete = discrete_tx.clone();
    let rx_video_evict = video_rx.clone();
    let rx_audio_evict = audio_rx.clone();
    let rx_audio_tap = audio_ref_tap.clone();
    let rx_voice_aec = voice_aec.clone();
    let mut rx_shutdown = shutdown_rx.clone();
    tokio::spawn(async move {
        let mut buf = vec![0u8; 2048];
        let mut video_engine = VideoReceiveEngine::new();
        let mut audio_jitter = AudioJitterDecoder::new(audio_layout, audio_frame_ms).ok();
        let mut last_frame_at: Option<Instant> = None;
        let mut bytes_in_window: u64 = 0;
        let mut window_start = Instant::now();

        loop {
            tokio::select! {
                _ = rx_shutdown.changed() => break,
                Some((new_layout, new_frame_ms)) = audio_reconfig_rx.recv() => {
                    audio_jitter = AudioJitterDecoder::new(new_layout, new_frame_ms).ok();
                }
                res = rx_udp.recv_from(&mut buf) => {
                    let Ok((n, _from)) = res else { continue };
                    let opened = {
                        let mut c = rx_cipher.lock().unwrap();
                        c.open_packet(&buf[..n])
                    };
                    let Ok((_outer, plaintext)) = opened else {
                        continue;
                    };
                    if plaintext.is_empty() {
                        continue;
                    }

                    bytes_in_window += n as u64;
                    let elapsed = window_start.elapsed();
                    if elapsed >= Duration::from_millis(500) {
                        let mbps = (bytes_in_window as f32 * 8.0) / (elapsed.as_secs_f32() * 1_000_000.0);
                        rx_telemetry.write().unwrap().bitrate_mbps = mbps;
                        bytes_in_window = 0;
                        window_start = Instant::now();
                    }

                    match ChannelId::from_u8(plaintext[0]) {
                        Ok(ChannelId::VideoDown) => {
                            if let Ok(shard) = VideoFecShard::decode_inner_plaintext(&plaintext)
                                && let Ok(outcome) = video_engine.ingest_verified_shard(shard)
                            {
                                if outcome.request_idr {
                                    let _ = pli_tx.try_send("unrecovered-frame-gap".into());
                                }
                                if let Some(frame) = outcome.frame {
                                    let now = Instant::now();
                                    if let Some(prev) = last_frame_at {
                                        let dt_ms = now.saturating_duration_since(prev).as_secs_f32() * 1000.0;
                                        let mut t = rx_telemetry.write().unwrap();
                                        t.push_frame_time_ms(dt_ms);
                                        t.fec_recovered_shards = video_engine.total_fec_recovered_shards();
                                    }
                                    last_frame_at = Some(now);
                                    let incoming_is_idr = frame.is_idr;
                                    if push_latest_video(&video_tx, &rx_video_evict, frame)
                                        && !incoming_is_idr
                                    {
                                        let _ = pli_tx.try_send("client-rx-queue-eviction".into());
                                    }
                                }
                            }
                        }
                        Ok(ChannelId::AudioDown) => {
                            if let Ok((ChannelId::AudioDown, pkt)) = decode_audio_datagram(&plaintext)
                                && let Some(jitter) = &mut audio_jitter
                            {
                                let frames = jitter.push_and_decode(pkt);
                                {
                                    let mut t = rx_telemetry.write().unwrap();
                                    t.waterfall.audio_buffer_ms = jitter.buffered_ms();
                                    t.audio_fec_recovered = jitter.packets_fec_recovered;
                                }
                                let tap = rx_audio_tap.read().unwrap().clone();
                                for pcm in frames {
                                    // Always feed downlink speaker PCM as far-end reference into WebRTC AEC3!
                                    rx_voice_aec
                                        .lock()
                                        .unwrap()
                                        .feed_far_end_interleaved(&pcm.samples, pcm.channels);
                                    if let Some(cb) = &tap {
                                        cb(&pcm);
                                    }
                                    // Drop oldest if audio playback falls behind so latency never balloons
                                    let mut to_send = pcm;
                                    while let Err(TrySendError::Full(ret)) = audio_tx.try_send(to_send) {
                                        to_send = ret;
                                        if rx_audio_evict.try_recv().is_err() {
                                            break;
                                        }
                                    }
                                }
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
                                if let Some(pkt) = retransmit {
                                    let sealed = rx_cipher.lock().unwrap().seal_packet(
                                        UdpPacketType::EncryptedData,
                                        0,
                                        &pkt,
                                    );
                                    if let Ok((_, wire)) = sealed {
                                        let _ = rx_udp.send_to(&wire, host_udp_addr).await;
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    });

    // Background Control + Input Tx task
    let tx_udp = udp_sock.clone();
    let tx_cipher = cipher.clone();
    let tx_discrete = discrete_tx.clone();
    let tx_telemetry = telemetry.clone();
    let tx_profile = link_profile.clone();
    let tx_clip_engine = clipboard_engine.clone();
    let tx_clip_ev = clipboard_tx;
    let tx_file_ev = file_event_tx;
    let tx_power_ev = power_result_tx;
    let mut tx_shutdown = shutdown_rx.clone();
    tokio::spawn(async move {
        let mut coalescer = MouseCoalescer::from_profile(&tx_profile);
        let mut input_seq: u16 = 0;
        let session_epoch = Instant::now();
        let mut keepalive_tick = tokio::time::interval(Duration::from_secs(2));
        let mut ping_nonce: u64 = 1;
        let mut pending_ping: Option<(u64, Instant)> = None;
        let mut incoming_files: HashMap<u64, (String, IncomingFileReceiver)> = HashMap::new();
        type OutboundOfferWaiters = Arc<Mutex<HashMap<u64, oneshot::Sender<(bool, u32, String)>>>>;
        let pending_outbound_offers: OutboundOfferWaiters = Arc::new(Mutex::new(HashMap::new()));
        let outbound_filenames: Arc<Mutex<HashMap<u64, String>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let cancelled_outbound: Arc<Mutex<std::collections::HashSet<u64>>> =
            Arc::new(Mutex::new(std::collections::HashSet::new()));

        loop {
            tokio::select! {
                _ = tx_shutdown.changed() => break,
                _ = keepalive_tick.tick() => {
                    // Send UDP keepalive + TCP RTT ping
                    let sealed = tx_cipher.lock().unwrap().seal_packet(
                        UdpPacketType::EncryptedKeepalive,
                        0,
                        &[],
                    );
                    if let Ok((_, wire)) = sealed {
                        let _ = tx_udp.send_to(&wire, host_udp_addr).await;
                    }
                    let nonce = ping_nonce;
                    ping_nonce += 1;
                    pending_ping = Some((nonce, Instant::now()));
                    let env = ControlEnvelope {
                        payload: Some(control_envelope::Payload::Ping(proto::KeepalivePing {
                            nonce,
                            sent_at_us: session_epoch.elapsed().as_micros() as u64,
                        })),
                    };
                    let mut w = tcp_tx.lock().await;
                    let _ = write_tcp_mux_frame(
                        &mut *w,
                        &TcpMuxFrame::new(
                            ChannelId::ControlSignaling,
                            Bytes::from(env.encode_to_vec()),
                        ),
                    ).await;
                }
                Some(reason) = pli_rx.recv() => {
                    debug!(%reason, "sending PLI/RequestIdr to host");
                    let env = ControlEnvelope {
                        payload: Some(control_envelope::Payload::RequestIdr(proto::RequestIdr {
                            stream_id: 0,
                            last_received_frame_id: 0,
                            reason,
                        })),
                    };
                    let mut w = tcp_tx.lock().await;
                    let _ = write_tcp_mux_frame(
                        &mut *w,
                        &TcpMuxFrame::new(
                            ChannelId::ControlSignaling,
                            Bytes::from(env.encode_to_vec()),
                        ),
                    ).await;
                }
                Ok(tcp_frame) = read_tcp_mux_frame(&mut tcp_rx) => {
                    if let Ok(env) = ControlEnvelope::decode(tcp_frame.payload.as_ref()) {
                        match (tcp_frame.channel, env.payload) {
                            (
                                ChannelId::ControlSignaling,
                                Some(control_envelope::Payload::Pong(pong)),
                            ) => {
                                if let Some((nonce, sent_at)) = pending_ping
                                    && pong.nonce == nonce
                                {
                                    let rtt_ms = sent_at.elapsed().as_secs_f32() * 1000.0;
                                    tx_telemetry.write().unwrap().waterfall.network_rtt_ms = rtt_ms;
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
                                if offer_proto.sha256_hash.len() == 32 {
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
                                let _ = tx_clip_ev.try_send(
                                    ClientClipboardEvent::RemoteFetchRequest {
                                        offer_id: req.offer_id,
                                        mime_type: req.mime_type,
                                        max_bytes: req.max_bytes,
                                    },
                                );
                            }
                            (
                                ChannelId::Clipboard,
                                Some(control_envelope::Payload::ClipboardFetchChunk(chunk)),
                            ) => {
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
                                ChannelId::FileTransfer,
                                Some(control_envelope::Payload::FileOffer(offer)),
                            ) => {
                                // Host -> Client bidirectional file receive (Guardrail #2: safe basename + .part + SHA-256)
                                let mut expected_sha = [0u8; 32];
                                let sha_ok = offer.sha256.len() == 32;
                                if sha_ok {
                                    expected_sha.copy_from_slice(&offer.sha256);
                                }
                                let created = if sha_ok {
                                    IncomingFileReceiver::create(
                                        offer.transfer_id,
                                        &client_file_save_dir,
                                        &offer.filename,
                                        offer.total_bytes,
                                        expected_sha,
                                        client_file_max_bytes,
                                    )
                                } else {
                                    Err("invalid SHA-256 length in file offer".into())
                                };
                                let (accepted, reason) = match created {
                                    Ok(recv) => {
                                        incoming_files
                                            .insert(offer.transfer_id, (offer.filename.clone(), recv));
                                        let _ = tx_file_ev.try_send(
                                            ClientFileTransferEvent::Started {
                                                transfer_id: offer.transfer_id,
                                                direction: "download".into(),
                                                filename: offer.filename.clone(),
                                                total_bytes: offer.total_bytes,
                                            },
                                        );
                                        (true, String::new())
                                    }
                                    Err(e) => (false, e),
                                };
                                let ack = ControlEnvelope {
                                    payload: Some(control_envelope::Payload::FileAccept(
                                        proto::FileTransferAccept {
                                            transfer_id: offer.transfer_id,
                                            accepted,
                                            reason,
                                            rate_limit_mbps: client_file_rate_limit,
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
                            (
                                ChannelId::FileTransfer,
                                Some(control_envelope::Payload::FileAccept(accept)),
                            ) => {
                                if let Some(tx_reply) = pending_outbound_offers
                                    .lock()
                                    .unwrap()
                                    .remove(&accept.transfer_id)
                                {
                                    let _ = tx_reply.send((
                                        accept.accepted,
                                        accept.rate_limit_mbps,
                                        accept.reason,
                                    ));
                                }
                            }
                            (
                                ChannelId::FileTransfer,
                                Some(control_envelope::Payload::FileChunk(chunk)),
                            ) => {
                                let tid = chunk.transfer_id;
                                let mut err_msg: Option<(String, String)> = None;
                                if let Some((fname, recv)) = incoming_files.get_mut(&tid) {
                                    if let Err(e) = recv.write_chunk(chunk.offset, &chunk.data) {
                                        err_msg = Some((fname.clone(), e));
                                    } else {
                                        let _ = tx_file_ev.try_send(
                                            ClientFileTransferEvent::Progress {
                                                transfer_id: tid,
                                                direction: "download".into(),
                                                filename: fname.clone(),
                                                transferred_bytes: recv.received_bytes(),
                                                total_bytes: recv.expected_bytes(),
                                            },
                                        );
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
                                    && let Some((fname, recv)) = incoming_files.remove(&tid)
                                {
                                    match recv.finish() {
                                        Ok(final_path) => {
                                            let digest = sha256_file(&final_path).unwrap_or([0u8; 32]);
                                            let sha_hex: String =
                                                digest.iter().map(|b| format!("{b:02x}")).collect();
                                            let saved_str =
                                                final_path.to_string_lossy().into_owned();
                                            let _ = tx_file_ev.try_send(
                                                ClientFileTransferEvent::Completed {
                                                    transfer_id: tid,
                                                    direction: "download".into(),
                                                    filename: fname,
                                                    saved_path: saved_str.clone(),
                                                    sha256_hex: sha_hex,
                                                },
                                            );
                                            let done = ControlEnvelope {
                                                payload: Some(
                                                    control_envelope::Payload::FileComplete(
                                                        proto::FileTransferComplete {
                                                            transfer_id: tid,
                                                            verified: true,
                                                            saved_path: saved_str,
                                                            error: String::new(),
                                                        },
                                                    ),
                                                ),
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
                                        }
                                        Err(e) => {
                                            let _ = tx_file_ev.try_send(
                                                ClientFileTransferEvent::Failed {
                                                    transfer_id: tid,
                                                    direction: "download".into(),
                                                    filename: fname,
                                                    reason: e.clone(),
                                                },
                                            );
                                        }
                                    }
                                }
                            }
                            (
                                ChannelId::FileTransfer,
                                Some(control_envelope::Payload::FileComplete(comp)),
                            ) => {
                                let fname = outbound_filenames
                                    .lock()
                                    .unwrap()
                                    .remove(&comp.transfer_id)
                                    .unwrap_or_else(|| format!("transfer-{}", comp.transfer_id));
                                if comp.verified {
                                    let _ = tx_file_ev.try_send(
                                        ClientFileTransferEvent::Completed {
                                            transfer_id: comp.transfer_id,
                                            direction: "upload".into(),
                                            filename: fname,
                                            saved_path: comp.saved_path,
                                            sha256_hex: String::new(),
                                        },
                                    );
                                } else {
                                    let _ = tx_file_ev.try_send(ClientFileTransferEvent::Failed {
                                        transfer_id: comp.transfer_id,
                                        direction: "upload".into(),
                                        filename: fname,
                                        reason: comp.error,
                                    });
                                }
                            }
                            (
                                ChannelId::FileTransfer,
                                Some(control_envelope::Payload::FileCancel(cancel)),
                            ) => {
                                incoming_files.remove(&cancel.transfer_id);
                                cancelled_outbound
                                    .lock()
                                    .unwrap()
                                    .insert(cancel.transfer_id);
                            }
                            _ => {}
                        }
                    }
                }
                Some(cmd) = cmd_rx.recv() => {
                    match cmd {
                        ClientCommand::RelativeMouse { dx, dy } => {
                            let now = Instant::now();
                            if let Some(rec) = coalescer.push(now, dx, dy) {
                                input_seq = input_seq.wrapping_add(1);
                                let ts = session_epoch.elapsed().as_micros() as u32;
                                if let Ok(inner) = encode_high_freq_batch(input_seq, ts, &[rec]) {
                                    let sealed = tx_cipher.lock().unwrap().seal_packet(
                                        UdpPacketType::EncryptedData,
                                        0,
                                        &inner,
                                    );
                                    if let Ok((_, wire)) = sealed {
                                        let _ = tx_udp.send_to(&wire, host_udp_addr).await;
                                    }
                                }
                            }
                        }
                        ClientCommand::AbsoluteMouse {
                            norm_x_u16,
                            norm_y_u16,
                            display_id,
                        } => {
                            input_seq = input_seq.wrapping_add(1);
                            let ts = session_epoch.elapsed().as_micros() as u32;
                            if let Ok(inner) = encode_high_freq_batch(
                                input_seq,
                                ts,
                                &[HighFreqInputRecord::AbsoluteMouse {
                                    norm_x_u16,
                                    norm_y_u16,
                                    display_id,
                                }],
                            ) {
                                let sealed = tx_cipher.lock().unwrap().seal_packet(
                                    UdpPacketType::EncryptedData,
                                    0,
                                    &inner,
                                );
                                if let Ok((_, wire)) = sealed {
                                    let _ = tx_udp.send_to(&wire, host_udp_addr).await;
                                }
                            }
                        }
                        ClientCommand::MouseScroll { dx, dy } => {
                            input_seq = input_seq.wrapping_add(1);
                            let ts = session_epoch.elapsed().as_micros() as u32;
                            if let Ok(inner) = encode_high_freq_batch(
                                input_seq,
                                ts,
                                &[HighFreqInputRecord::MouseScroll { dx, dy }],
                            ) {
                                let sealed = tx_cipher.lock().unwrap().seal_packet(
                                    UdpPacketType::EncryptedData,
                                    0,
                                    &inner,
                                );
                                if let Ok((_, wire)) = sealed {
                                    let _ = tx_udp.send_to(&wire, host_udp_addr).await;
                                }
                            }
                        }
                        ClientCommand::Discrete(ev) => {
                            // Flush any pending coalesced mouse delta right before a button click
                            let now = Instant::now();
                            if let Some(rec) = coalescer.flush_now(now) {
                                input_seq = input_seq.wrapping_add(1);
                                let ts = session_epoch.elapsed().as_micros() as u32;
                                if let Ok(inner) = encode_high_freq_batch(input_seq, ts, &[rec]) {
                                    let sealed = tx_cipher.lock().unwrap().seal_packet(
                                        UdpPacketType::EncryptedData,
                                        0,
                                        &inner,
                                    );
                                    if let Ok((_, wire)) = sealed {
                                        let _ = tx_udp.send_to(&wire, host_udp_addr).await;
                                    }
                                }
                            }
                            let inner = tx_discrete.lock().unwrap().push_and_build_packet(ev, 0, 0);
                            let sealed = tx_cipher.lock().unwrap().seal_packet(
                                UdpPacketType::EncryptedData,
                                0,
                                &inner,
                            );
                            if let Ok((_, wire)) = sealed {
                                let _ = tx_udp.send_to(&wire, host_udp_addr).await;
                            }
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
                        ClientCommand::GamepadAnalog {
                            slot,
                            lx,
                            ly,
                            rx,
                            ry,
                            lt,
                            rt,
                        } => {
                            input_seq = input_seq.wrapping_add(1);
                            let ts = session_epoch.elapsed().as_micros() as u32;
                            if let Ok(inner) = encode_high_freq_batch(
                                input_seq,
                                ts,
                                &[HighFreqInputRecord::GamepadAnalog {
                                    slot,
                                    lx,
                                    ly,
                                    rx,
                                    ry,
                                    lt,
                                    rt,
                                }],
                            ) {
                                let sealed = tx_cipher.lock().unwrap().seal_packet(
                                    UdpPacketType::EncryptedData,
                                    0,
                                    &inner,
                                );
                                if let Ok((_, wire)) = sealed {
                                    let _ = tx_udp.send_to(&wire, host_udp_addr).await;
                                }
                            }
                        }
                        ClientCommand::GamepadImu { slot, gyro, accel } => {
                            input_seq = input_seq.wrapping_add(1);
                            let ts = session_epoch.elapsed().as_micros() as u32;
                            if let Ok(inner) = encode_high_freq_batch(
                                input_seq,
                                ts,
                                &[HighFreqInputRecord::GamepadImu { slot, gyro, accel }],
                            ) {
                                let sealed = tx_cipher.lock().unwrap().seal_packet(
                                    UdpPacketType::EncryptedData,
                                    0,
                                    &inner,
                                );
                                if let Ok((_, wire)) = sealed {
                                    let _ = tx_udp.send_to(&wire, host_udp_addr).await;
                                }
                            }
                        }
                        ClientCommand::VoiceOpusDatagram(datagram) => {
                            let sealed = tx_cipher.lock().unwrap().seal_packet(
                                UdpPacketType::EncryptedData,
                                0,
                                &datagram,
                            );
                            if let Ok((_, wire)) = sealed {
                                let _ = tx_udp.send_to(&wire, host_udp_addr).await;
                            }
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
                            // Offload rate-limited (<= 2 MiB/s) chunked transfer so control/input never stalls!
                            let tx_clone = tcp_tx.clone();
                            let (max_chunk, max_bps) = {
                                let eng = tx_clip_engine.lock().unwrap();
                                (eng.max_chunk_bytes(), eng.max_transfer_bytes_per_sec())
                            };
                            tokio::spawn(async move {
                                let total_bytes = data.len() as u64;
                                let slicer = ClipboardSyncEngine::with_params(
                                    Duration::from_millis(500),
                                    max_chunk,
                                    max_bps,
                                );
                                for (offset, chunk_data, is_last) in
                                    slicer.slice_for_lazy_send(&data)
                                {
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
                                        tokio::time::sleep(pace).await;
                                    }
                                }
                            });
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
                        ClientCommand::CameraUplinkDatagram(datagram) => {
                            let sealed = tx_cipher.lock().unwrap().seal_packet(
                                UdpPacketType::EncryptedData,
                                0,
                                &datagram,
                            );
                            if let Ok((_, wire)) = sealed {
                                let _ = tx_udp.send_to(&wire, host_udp_addr).await;
                            }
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
                            rate_limit_mbps,
                        } => {
                            // Guardrail #2: Offload SHA-256 + 24KB paced streaming so P0 input/control never stalls!
                            let tx_clone = tcp_tx.clone();
                            let pending_map = pending_outbound_offers.clone();
                            let fname_map = outbound_filenames.clone();
                            let cancel_set = cancelled_outbound.clone();
                            let ev_tx = tx_file_ev.clone();
                            tokio::spawn(async move {
                                let fname = path
                                    .file_name()
                                    .and_then(|s| s.to_str())
                                    .unwrap_or("file.bin")
                                    .to_owned();
                                let meta = match std::fs::metadata(&path) {
                                    Ok(m) => m,
                                    Err(e) => {
                                        let _ = ev_tx.try_send(ClientFileTransferEvent::Failed {
                                            transfer_id,
                                            direction: "upload".into(),
                                            filename: fname,
                                            reason: format!("stat failed: {e}"),
                                        });
                                        return;
                                    }
                                };
                                let total_bytes = meta.len();
                                let path_for_hash = path.clone();
                                let digest = match tokio::task::spawn_blocking(move || {
                                    sha256_file(&path_for_hash)
                                })
                                .await
                                {
                                    Ok(Ok(d)) => d,
                                    _ => {
                                        let _ = ev_tx.try_send(ClientFileTransferEvent::Failed {
                                            transfer_id,
                                            direction: "upload".into(),
                                            filename: fname,
                                            reason: "failed to compute SHA-256".into(),
                                        });
                                        return;
                                    }
                                };
                                let (accept_tx, accept_rx) = oneshot::channel();
                                pending_map.lock().unwrap().insert(transfer_id, accept_tx);
                                fname_map.lock().unwrap().insert(transfer_id, fname.clone());
                                let _ = ev_tx.try_send(ClientFileTransferEvent::Started {
                                    transfer_id,
                                    direction: "upload".into(),
                                    filename: fname.clone(),
                                    total_bytes,
                                });
                                let offer = ControlEnvelope {
                                    payload: Some(control_envelope::Payload::FileOffer(
                                        proto::FileTransferOffer {
                                            transfer_id,
                                            filename: fname.clone(),
                                            total_bytes,
                                            sha256: Bytes::copy_from_slice(&digest),
                                            from_host: false,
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
                                        return;
                                    }
                                }
                                let Ok(Ok((accepted, host_rate, reason))) =
                                    tokio::time::timeout(Duration::from_secs(10), accept_rx).await
                                else {
                                    let _ = ev_tx.try_send(ClientFileTransferEvent::Failed {
                                        transfer_id,
                                        direction: "upload".into(),
                                        filename: fname,
                                        reason: "timed out waiting for host accept".into(),
                                    });
                                    return;
                                };
                                if !accepted {
                                    let _ = ev_tx.try_send(ClientFileTransferEvent::Failed {
                                        transfer_id,
                                        direction: "upload".into(),
                                        filename: fname,
                                        reason,
                                    });
                                    return;
                                }
                                let eff_rate = rate_limit_mbps.min(host_rate.max(5)).clamp(5, 100);
                                let mut pacer = FileRatePacer::new_mb_per_sec(eff_rate);
                                let Ok(mut file) = tokio::fs::File::open(&path).await else {
                                    return;
                                };
                                let mut buf = vec![0u8; FILE_TRANSFER_CHUNK_BYTES];
                                let mut offset: u64 = 0;
                                loop {
                                    if cancel_set.lock().unwrap().remove(&transfer_id) {
                                        break;
                                    }
                                    let n = match file.read(&mut buf).await {
                                        Ok(n) => n,
                                        Err(_) => break,
                                    };
                                    let is_last = n == 0 || offset + (n as u64) >= total_bytes;
                                    let wait = pacer.reserve(n, Instant::now());
                                    if !wait.is_zero() {
                                        tokio::time::sleep(wait).await;
                                    }
                                    let env = ControlEnvelope {
                                        payload: Some(control_envelope::Payload::FileChunk(
                                            proto::FileTransferChunk {
                                                transfer_id,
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
                                    let _ = ev_tx.try_send(ClientFileTransferEvent::Progress {
                                        transfer_id,
                                        direction: "upload".into(),
                                        filename: fname.clone(),
                                        transferred_bytes: offset,
                                        total_bytes,
                                    });
                                    if is_last {
                                        break;
                                    }
                                }
                            });
                        }
                        ClientCommand::CancelFileTransfer { transfer_id } => {
                            cancelled_outbound.lock().unwrap().insert(transfer_id);
                            incoming_files.remove(&transfer_id);
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::FileCancel(
                                    proto::FileTransferCancel {
                                        transfer_id,
                                        reason: "cancelled by client".into(),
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
                        ClientCommand::RequestIdr { reason } => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::RequestIdr(
                                    proto::RequestIdr {
                                        stream_id: 0,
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
                        ClientCommand::Disconnect => {
                            let env = ControlEnvelope {
                                payload: Some(control_envelope::Payload::StopStream(
                                    proto::StopStreamRequest {
                                        reason: "client-disconnect".into(),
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
                            ).await;
                            break;
                        }
                    }
                }
            }
        }
        warn!("client control/input task stopped");
    });

    Ok(ConnectOutcome::Connected(Box::new(ActiveClientSession {
        host_id: host_node_id,
        host_name: host_hello.host_name,
        host_tcp_addr: target_ep.tcp_addr,
        session_id: secrets.session_id,
        link_profile,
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
        power_result_rx,
        telemetry,
        audio_ref_tap,
        voice_aec,
        voice_encoder: Mutex::new(None),
        voice_seq: std::sync::atomic::AtomicU16::new(0),
        voice_ts_48k: std::sync::atomic::AtomicU32::new(0),
        asr_seq: std::sync::atomic::AtomicU64::new(0),
        next_transfer_id: AtomicU64::new(0),
        camera_frame_seq: std::sync::atomic::AtomicU32::new(0),
        clipboard_engine,
        audio_reconfig_tx,
        cmd_tx,
        shutdown_tx,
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
    if video.chroma == ChromaSubsampling::Yuv444 {
        if vc.supports_yuv444 {
            // Hardware 4:4:4 supported
        } else if vc.supports_sw_yuv444 {
            // SW 4:4:4 ("Sharp Text") guardrail: force static-frame downclock & <= 60fps cap
            video.static_frame_downclock = true;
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

fn push_latest_video(
    tx: &Sender<ReassembledVideoFrame>,
    rx_evict: &Receiver<ReassembledVideoFrame>,
    mut frame: ReassembledVideoFrame,
) -> bool {
    let mut evicted = false;
    loop {
        match tx.try_send(frame) {
            Ok(()) => return evicted,
            Err(TrySendError::Full(returned)) => {
                frame = returned;
                if rx_evict.try_recv().is_ok() {
                    evicted = true;
                }
            }
            Err(TrySendError::Disconnected(_)) => return evicted,
        }
    }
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
        LinkProfileKind::TailscaleDerp => proto::LinkProfileKind::TailscaleDerp,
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
