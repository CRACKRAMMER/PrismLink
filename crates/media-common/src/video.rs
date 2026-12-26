use bytes::Bytes;
use prismlink_protocol::LinkProfile;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForcedEncoder {
    #[default]
    Auto,
    Vaapi,
    Nvenc,
    Amf,
    Qsv,
    VideoToolbox,
    SwX264,
    SwX265,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwEncoderPreset {
    #[default]
    Ultrafast,
    Superfast,
    Veryfast,
}

impl SwEncoderPreset {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ultrafast => "ultrafast",
            Self::Superfast => "superfast",
            Self::Veryfast => "veryfast",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SwRateControl {
    #[default]
    Cbr,
    Vbr,
    Crf,
}

/// Software encoder fine tuning (first-class optimization for no-GPU VMs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SwEncoderTuning {
    pub forced_encoder: ForcedEncoder,
    pub preset: SwEncoderPreset,
    /// `0` = automatic low-latency slice threads (clamped to 2..=8).
    pub threads: u32,
    pub rate_control: SwRateControl,
    /// CRF value when `rate_control == Crf` (18..=35).
    pub crf: u32,
    /// VBV buffer duration in milliseconds (16..=500).
    pub vbv_ms: u32,
    pub hw_low_latency: bool,
    pub static_frame_downclock: bool,
}

impl Default for SwEncoderTuning {
    fn default() -> Self {
        Self {
            forced_encoder: ForcedEncoder::Auto,
            preset: SwEncoderPreset::Ultrafast,
            threads: 0,
            rate_control: SwRateControl::Cbr,
            crf: 23,
            vbv_ms: 40,
            hw_low_latency: true,
            static_frame_downclock: true,
        }
    }
}

/// Decoded/captured I420 planar video frame used by the Client Camera -> Host Virtual Camera pipeline.
#[derive(Debug, Clone)]
pub struct CameraFrameI420 {
    pub width: u32,
    pub height: u32,
    pub pts_us: u64,
    pub y_plane: Bytes,
    pub u_plane: Bytes,
    pub v_plane: Bytes,
}

/// Generate a crisp animated 720p/1080p SMPTE-style color bar + moving block synthetic I420 camera frame.
/// Used whenever a machine has no physical `/dev/video*` webcam so the entire Camera Uplink -> PipeWire
/// Virtual Camera pipeline can be verified end-to-end with real advancing video frames.
pub fn generate_synthetic_camera_i420(
    width: u32,
    height: u32,
    frame_index: u32,
    pts_us: u64,
) -> CameraFrameI420 {
    let w = (width & !1).max(16) as usize;
    let h = (height & !1).max(16) as usize;
    let cw = w / 2;
    let ch = h / 2;
    let mut y_plane = vec![16u8; w * h];
    let mut u_plane = vec![128u8; cw * ch];
    let mut v_plane = vec![128u8; cw * ch];

    // 8 standard BT.709 color bars: White, Yellow, Cyan, Green, Magenta, Red, Blue, Black
    const BARS: [(u8, u8, u8); 8] = [
        (235, 128, 128),
        (210, 16, 146),
        (170, 166, 16),
        (145, 54, 34),
        (106, 202, 222),
        (81, 90, 240),
        (41, 240, 110),
        (16, 128, 128),
    ];

    for row in 0..h {
        let row_off = row * w;
        for col in 0..w {
            let idx = (col * 8 / w).min(7);
            y_plane[row_off + col] = BARS[idx].0;
        }
    }
    for row in 0..ch {
        let row_off = row * cw;
        for col in 0..cw {
            let idx = (col * 8 / cw).min(7);
            u_plane[row_off + col] = BARS[idx].1;
            v_plane[row_off + col] = BARS[idx].2;
        }
    }

    // Animated moving white/cyan marker bar to prove live advancing frame telemetry
    let box_w = (w / 10).max(16) & !1;
    let box_h = (h / 10).max(16) & !1;
    let bx = (((frame_index as usize) * 12) % (w.saturating_sub(box_w).max(2))) & !1;
    let by = (h / 2).saturating_sub(box_h / 2) & !1;
    for row in by..(by + box_h).min(h) {
        for col in bx..(bx + box_w).min(w) {
            y_plane[row * w + col] = 235;
        }
    }
    for row in (by / 2)..((by + box_h) / 2).min(ch) {
        for col in (bx / 2)..((bx + box_w) / 2).min(cw) {
            u_plane[row * cw + col] = 200;
            v_plane[row * cw + col] = 64;
        }
    }

    CameraFrameI420 {
        width: w as u32,
        height: h as u32,
        pts_us,
        y_plane: Bytes::from(y_plane),
        u_plane: Bytes::from(u_plane),
        v_plane: Bytes::from(v_plane),
    }
}

/// Wire format codec tag for encrypted UDP `ChannelId::CameraUplink` (`0x0A`).
pub const CAMERA_WIRE_CODEC_H264: u8 = 1;
pub const CAMERA_WIRE_CODEC_RAW_I420: u8 = 4;
pub const CAMERA_UPLINK_HDR_LEN: usize = 22;
/// Strictly <= 1050B so `22 + 1050 + 60B crypto = 1132B <= 1150B` (safe across LAN, Tailscale P2P, and DERP).
pub const CAMERA_UPLINK_MAX_CHUNK_PAYLOAD: usize = 1050;

/// Packetize an encoded camera uplink frame (H.264 Annex-B or Raw I420) into MTU-safe `ChannelId::CameraUplink` datagrams.
pub fn encode_camera_uplink_chunks(
    codec_tag: u8,
    frame_id: u32,
    width: u16,
    height: u16,
    pts_us: u64,
    payload: &[u8],
) -> Vec<Bytes> {
    if payload.is_empty() {
        return Vec::new();
    }
    let chunk_count = payload.len().div_ceil(CAMERA_UPLINK_MAX_CHUNK_PAYLOAD);
    if chunk_count > u16::MAX as usize {
        return Vec::new();
    }
    let total_u16 = chunk_count as u16;
    let mut out = Vec::with_capacity(chunk_count);
    for (idx, slice) in payload.chunks(CAMERA_UPLINK_MAX_CHUNK_PAYLOAD).enumerate() {
        let mut buf = Vec::with_capacity(CAMERA_UPLINK_HDR_LEN + slice.len());
        buf.push(prismlink_protocol::ChannelId::CameraUplink as u8);
        buf.push(codec_tag);
        buf.extend_from_slice(&frame_id.to_be_bytes());
        buf.extend_from_slice(&(idx as u16).to_be_bytes());
        buf.extend_from_slice(&total_u16.to_be_bytes());
        buf.extend_from_slice(&width.to_be_bytes());
        buf.extend_from_slice(&height.to_be_bytes());
        buf.extend_from_slice(&pts_us.to_be_bytes());
        buf.extend_from_slice(slice);
        out.push(Bytes::from(buf));
    }
    out
}

/// Completed camera uplink frame reassembled on the Host from `ChannelId::CameraUplink` UDP shards.
#[derive(Debug, Clone)]
pub struct ReassembledCameraFrame {
    pub codec_tag: u8,
    pub frame_id: u32,
    pub width: u32,
    pub height: u32,
    pub pts_us: u64,
    pub payload: Vec<u8>,
}

/// Zero-stall single-in-flight frame reassembler for low-latency `ChannelId::CameraUplink` UDP packets.
/// Always drops stale frames immediately when a newer `frame_id` arrives (never blocks or buffers).
#[derive(Default)]
pub struct CameraUplinkReassembler {
    active_frame_id: Option<u32>,
    codec_tag: u8,
    width: u32,
    height: u32,
    pts_us: u64,
    chunks: Vec<Option<Vec<u8>>>,
    received: usize,
}

impl CameraUplinkReassembler {
    pub fn push_datagram(&mut self, plaintext: &[u8]) -> Option<ReassembledCameraFrame> {
        if plaintext.len() <= CAMERA_UPLINK_HDR_LEN
            || plaintext[0] != prismlink_protocol::ChannelId::CameraUplink as u8
        {
            return None;
        }
        let codec_tag = plaintext[1];
        let frame_id = u32::from_be_bytes([plaintext[2], plaintext[3], plaintext[4], plaintext[5]]);
        let chunk_idx = u16::from_be_bytes([plaintext[6], plaintext[7]]) as usize;
        let chunk_count = u16::from_be_bytes([plaintext[8], plaintext[9]]) as usize;
        let width = u32::from(u16::from_be_bytes([plaintext[10], plaintext[11]]));
        let height = u32::from(u16::from_be_bytes([plaintext[12], plaintext[13]]));
        let pts_us = u64::from_be_bytes([
            plaintext[14],
            plaintext[15],
            plaintext[16],
            plaintext[17],
            plaintext[18],
            plaintext[19],
            plaintext[20],
            plaintext[21],
        ]);
        if chunk_count == 0 || chunk_idx >= chunk_count || chunk_count > 1024 {
            return None;
        }
        let body = &plaintext[CAMERA_UPLINK_HDR_LEN..];

        if self.active_frame_id != Some(frame_id) {
            if let Some(prev) = self.active_frame_id
                && frame_id < prev
                && prev.wrapping_sub(frame_id) < 10_000
            {
                return None;
            }
            self.active_frame_id = Some(frame_id);
            self.codec_tag = codec_tag;
            self.width = width;
            self.height = height;
            self.pts_us = pts_us;
            self.chunks = vec![None; chunk_count];
            self.received = 0;
        }
        if self.chunks.len() != chunk_count {
            return None;
        }
        if self.chunks[chunk_idx].is_none() {
            self.chunks[chunk_idx] = Some(body.to_vec());
            self.received += 1;
        }
        if self.received == chunk_count {
            let total_len: usize = self
                .chunks
                .iter()
                .map(|c| c.as_ref().map_or(0, Vec::len))
                .sum();
            let mut payload = Vec::with_capacity(total_len);
            for part in self.chunks.drain(..).flatten() {
                payload.extend_from_slice(&part);
            }
            self.received = 0;
            return Some(ReassembledCameraFrame {
                codec_tag: self.codec_tag,
                frame_id,
                width: self.width,
                height: self.height,
                pts_us: self.pts_us,
                payload,
            });
        }
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ChromaSubsampling {
    Yuv420,
    Yuv444,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ColorSpace {
    Bt709Sdr,
    Bt2020Hdr10,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub display_id: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    /// Refresh rate in millihertz (e.g., 120_000 for 120Hz, 143_998 for 144Hz).
    pub refresh_mhz: u32,
    pub primary: bool,
    pub hdr_capable: bool,
    pub virtual_display: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncoderCapability {
    pub codec: VideoCodec,
    pub max_width: u32,
    pub max_height: u32,
    pub max_fps: u32,
    /// Strictly hardware-accelerated YUV 4:4:4 (`hw_444`). NEVER falsely reported!
    pub supports_yuv444: bool,
    /// Explicitly separated software YUV 4:4:4 ("Sharp Text" `sw_444`) support.
    pub supports_sw_yuv444: bool,
    pub supports_hdr10: bool,
    pub hardware_accelerated: bool,
    pub backend_label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamVideoConfig {
    pub display_id: u32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub codec: VideoCodec,
    pub chroma: ChromaSubsampling,
    pub color_space: ColorSpace,
    pub target_bitrate_kbps: u32,
    pub intra_refresh: bool,
    pub static_frame_downclock: bool,
    #[serde(default)]
    pub constant_fps: bool,
}

/// Platform-agnostic hardware-encoded bitstream packet emitted from a platform `VideoPipeline`
/// (after internal GPU zero-copy capture -> compute -> encode) to `host-core`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedPacket {
    pub stream_id: u8,
    pub frame_id: u32,
    pub capture_ts_us: u64,
    pub capture_duration_us: u32,
    pub convert_duration_us: u32,
    pub encode_duration_us: u32,
    pub is_software_encoder: bool,
    pub codec: VideoCodec,
    pub is_idr: bool,
    pub has_codec_config: bool,
    pub payload: Bytes,
}

/// One-click scene presets shared across Client UI and Host encoder configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ScenePreset {
    /// Competitive FPS: 120-240Hz, YUV 4:2:0, Intra-Refresh, minimal jitter buffer, fast mouse coalescing.
    FpsEsports,
    /// Coding & Office: crisp 4:4:4 chroma, static-frame downclocking, full lazy clipboard + voice/ASR.
    Studio444,
    /// Mobile / DERP Eco: conservative bitrate, aggressive dynamic RS-FEC, battery/bandwidth friendly.
    MobileEco,
}

impl ScenePreset {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::FpsEsports => "FPS Esports",
            Self::Studio444 => "4:4:4 Studio Code",
            Self::MobileEco => "Mobile / DERP Eco",
        }
    }

    pub fn build_video_config(self, display_id: u32, profile: &LinkProfile) -> StreamVideoConfig {
        match self {
            Self::FpsEsports => StreamVideoConfig {
                display_id,
                width: 2560,
                height: 1440,
                fps: 120,
                codec: VideoCodec::Hevc,
                chroma: ChromaSubsampling::Yuv420,
                color_space: ColorSpace::Bt709Sdr,
                target_bitrate_kbps: profile
                    .default_bitrate_kbps
                    .clamp(profile.min_bitrate_kbps, profile.max_bitrate_kbps),
                intra_refresh: true,
                static_frame_downclock: false,
                constant_fps: false,
            },
            Self::Studio444 => StreamVideoConfig {
                display_id,
                width: 3840,
                height: 2160,
                fps: 60,
                codec: VideoCodec::Hevc,
                chroma: ChromaSubsampling::Yuv444,
                color_space: ColorSpace::Bt709Sdr,
                target_bitrate_kbps: (profile.default_bitrate_kbps * 3 / 4)
                    .clamp(profile.min_bitrate_kbps, profile.max_bitrate_kbps),
                intra_refresh: false,
                static_frame_downclock: true,
                constant_fps: false,
            },
            Self::MobileEco => StreamVideoConfig {
                display_id,
                width: 1920,
                height: 1080,
                fps: 60,
                codec: VideoCodec::Hevc,
                chroma: ChromaSubsampling::Yuv420,
                color_space: ColorSpace::Bt709Sdr,
                target_bitrate_kbps: 12_000
                    .clamp(profile.min_bitrate_kbps, profile.max_bitrate_kbps),
                intra_refresh: true,
                static_frame_downclock: true,
                constant_fps: false,
            },
        }
    }
}
