use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use prismlink_client_core::{ActiveClientSession, ConnectOptions, ConnectOutcome, connect_to_host};
use prismlink_media_common::{
    AudioChannelLayout, ClipboardFormatMeta, GamepadKind, ScenePreset, VideoCodec, sha256_bytes,
};
use prismlink_protocol::{DiscreteEventKind, IdentityKeypair, LinkProfileKind};

uniffi::setup_scaffolding!();

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidVideoFrame {
    pub frame_id: u32,
    pub timestamp_us: u64,
    pub is_idr: bool,
    pub codec: String,
    pub payload: Vec<u8>,
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AndroidAudioFrame {
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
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

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum PrismLinkFfiError {
    #[error("PIN required for host {host_name} ({fingerprint})")]
    PinRequired {
        host_name: String,
        fingerprint: String,
    },
    #[error("Connection failed: {reason}")]
    ConnectionFailed { reason: String },
    #[error("Invalid address: {reason}")]
    InvalidAddress { reason: String },
}

#[derive(uniffi::Object)]
pub struct PrismLinkAndroidClient {
    rt: tokio::runtime::Runtime,
    identity: IdentityKeypair,
    session: Mutex<Option<Box<ActiveClientSession>>>,
}

impl Default for PrismLinkAndroidClient {
    fn default() -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .thread_name("prismlink-android-net")
            .build()
            .expect("tokio runtime init");
        Self {
            rt,
            identity: IdentityKeypair::generate(),
            session: Mutex::new(None),
        }
    }
}

#[uniffi::export]
impl PrismLinkAndroidClient {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    pub fn client_fingerprint(&self) -> String {
        self.identity.node_id().short_fingerprint()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn connect_lan(
        &self,
        host_tcp_addr: String,
        udp_port: u16,
        pin: Option<String>,
        codec: String,
        width: u32,
        height: u32,
        fps: u32,
    ) -> Result<String, PrismLinkFfiError> {
        self.disconnect();
        let tcp_addr: SocketAddr =
            host_tcp_addr
                .parse()
                .map_err(|e| PrismLinkFfiError::InvalidAddress {
                    reason: format!("{host_tcp_addr}: {e}"),
                })?;

        let parsed_codec = match codec.to_ascii_lowercase().as_str() {
            "h264" | "avc" => VideoCodec::H264,
            "av1" => VideoCodec::Av1,
            _ => VideoCodec::Hevc,
        };

        let mut opts = ConnectOptions::direct_lan(tcp_addr, udp_port, ScenePreset::FpsEsports);
        opts.client_name = "PrismLink-Android".to_owned();
        opts.preferred_codec = parsed_codec;
        opts.preferred_audio_layout = AudioChannelLayout::Stereo20;
        opts.target_width = width.clamp(640, 3840);
        opts.target_height = height.clamp(360, 2160);
        opts.target_fps = fps.clamp(30, 120);
        opts.pairing_pin = pin;

        match self.rt.block_on(connect_to_host(&self.identity, opts)) {
            Ok(ConnectOutcome::Connected(sess)) => {
                let negotiated = format!("{:?}", sess.negotiated_codec).to_ascii_lowercase();
                *self.session.lock().unwrap() = Some(sess);
                Ok(negotiated)
            }
            Ok(ConnectOutcome::PinRequired {
                host_name,
                host_fingerprint,
                ..
            }) => Err(PrismLinkFfiError::PinRequired {
                host_name,
                fingerprint: host_fingerprint,
            }),
            Err(e) => Err(PrismLinkFfiError::ConnectionFailed {
                reason: e.to_string(),
            }),
        }
    }

    pub fn poll_video_frame(&self, timeout_ms: u32) -> Option<AndroidVideoFrame> {
        let guard = self.session.lock().unwrap();
        let sess = guard.as_ref()?;
        let codec_str = format!("{:?}", sess.negotiated_codec).to_ascii_lowercase();
        let rx = sess.video_rx.clone();
        drop(guard);

        let vf = if timeout_ms == 0 {
            rx.try_recv().ok()?
        } else {
            rx.recv_timeout(Duration::from_millis(u64::from(timeout_ms)))
                .ok()?
        };
        Some(AndroidVideoFrame {
            frame_id: vf.frame_id,
            timestamp_us: vf.timestamp_us,
            is_idr: vf.is_idr,
            codec: codec_str,
            payload: vf.payload.to_vec(),
        })
    }

    pub fn poll_audio_pcm(&self) -> Option<AndroidAudioFrame> {
        let guard = self.session.lock().unwrap();
        let sess = guard.as_ref()?;
        let pcm = sess.audio_rx.try_recv().ok()?;
        Some(AndroidAudioFrame {
            sample_rate_hz: pcm.sample_rate_hz,
            channels: pcm.channels,
            samples: pcm.samples,
        })
    }

    pub fn push_mic_pcm(&self, mono_48k: Vec<f32>) {
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            sess.push_mic_pcm_48k_mono(&mono_48k);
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
        if let Some(sess) = self.session.lock().unwrap().as_ref() {
            let bytes = text.into_bytes();
            let hash = sha256_bytes(&bytes);
            sess.offer_local_clipboard(
                hash,
                vec![ClipboardFormatMeta {
                    mime_type: "text/plain;charset=utf-8".to_owned(),
                    byte_len: bytes.len() as u64,
                }],
            );
        }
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
        let guard = self.session.lock().unwrap();
        let sess = guard.as_ref()?;
        let mut tel = sess.telemetry.write().unwrap();
        let r = tel.throttled_readout(Instant::now());
        let link_label = match tel.link_kind {
            LinkProfileKind::LanDirect => "LAN Direct",
            LinkProfileKind::TailscaleP2p => "Tailscale P2P",
            LinkProfileKind::TailscaleDerp => "Tailscale DERP",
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

    pub fn disconnect(&self) {
        if let Some(sess) = self.session.lock().unwrap().take() {
            sess.disconnect();
        }
    }
}
