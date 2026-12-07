use std::ffi::{CStr, CString, c_char, c_int};
use std::ptr;
use std::slice;
use std::time::Instant;

use bytes::Bytes;
use prismlink_host_core::HostError;
use prismlink_media_common::{
    ChromaSubsampling, ColorSpace, EncodedPacket, EncoderCapability, StreamVideoConfig,
    SwEncoderPreset, SwEncoderTuning, SwRateControl, VideoCodec,
};

/// Borrowed DMA-BUF plane & modifier descriptor passed from PipeWire to `LinuxGpuEncoder`.
///
/// Ownership invariant: `fds[i]` are **borrowed** from PipeWire for the duration of the encode call
/// and MUST NEVER be closed by the encoder.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PlDmaBufDesc {
    pub width: u32,
    pub height: u32,
    pub drm_fourcc: u32,
    pub num_planes: u32,
    pub modifier: u64,
    pub fds: [i32; 4],
    pub offsets: [u32; 4],
    pub strides: [u32; 4],
    pub sizes: [u32; 4],
    pub data_type: u32,
    pub _pad: u32,
    pub cpu_ptr: *const u8,
    pub cpu_ptrs: [*const u8; 4],
}

#[repr(C)]
struct PlVaapiEncoderConfig {
    width: u32,
    height: u32,
    fps: u32,
    bitrate_kbps: u32,
    codec_id: u32,
    full_range: u32,
    hdr10: u32,
    chroma_444: u32,
    render_node: *const c_char,
}

#[repr(C)]
struct PlSwEncoderOptions {
    preset_idx: u32,
    threads: u32,
    rate_control: u32,
    crf: u32,
    vbv_ms: u32,
}

#[repr(C)]
struct PlVaapiEncoderOpaque {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn pl_vaapi_probe_profile(codec_id: u32, hdr10: u32, chroma_444: u32) -> c_int;

    fn pl_vaapi_find_render_node_for_dmabuf(
        desc: *const PlDmaBufDesc,
        codec_id: u32,
        out_path: *mut c_char,
        out_cap: usize,
    ) -> c_int;

    fn pl_vaapi_enc_create(
        cfg: *const PlVaapiEncoderConfig,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> *mut PlVaapiEncoderOpaque;

    fn pl_vaapi_enc_render_node(enc: *const PlVaapiEncoderOpaque) -> *const c_char;

    fn pl_vaapi_enc_update_bitrate(enc: *mut PlVaapiEncoderOpaque, bitrate_kbps: u32);

    fn pl_vaapi_enc_encode_dmabuf(
        enc: *mut PlVaapiEncoderOpaque,
        desc: *const PlDmaBufDesc,
        pts_us: i64,
        force_idr: c_int,
        out_data: *mut *const u8,
        out_len: *mut usize,
        out_is_idr: *mut c_int,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> c_int;

    fn pl_vaapi_enc_repeat_last_frame(
        enc: *mut PlVaapiEncoderOpaque,
        pts_us: i64,
        force_idr: c_int,
        out_data: *mut *const u8,
        out_len: *mut usize,
        out_is_idr: *mut c_int,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> c_int;

    fn pl_vaapi_enc_encode_test_frame(
        enc: *mut PlVaapiEncoderOpaque,
        frame_index: u32,
        pts_us: i64,
        force_idr: c_int,
        out_data: *mut *const u8,
        out_len: *mut usize,
        out_is_idr: *mut c_int,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> c_int;

    fn pl_vaapi_enc_destroy(enc: *mut PlVaapiEncoderOpaque);

    fn pl_sw_enc_create_tuned(
        cfg: *const PlVaapiEncoderConfig,
        opts: *const PlSwEncoderOptions,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> *mut PlSwEncoderOpaque;

    fn pl_nvenc_probe_codec(codec_id: u32) -> c_int;

    fn pl_nvenc_enc_create(
        cfg: *const PlVaapiEncoderConfig,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> *mut PlSwEncoderOpaque;

    fn pl_sw_enc_backend_name(enc: *const PlSwEncoderOpaque) -> *const c_char;
    fn pl_sw_enc_update_bitrate(enc: *mut PlSwEncoderOpaque, bitrate_kbps: u32);

    fn pl_sw_enc_encode_frame(
        enc: *mut PlSwEncoderOpaque,
        desc: *const PlDmaBufDesc,
        pts_us: i64,
        force_idr: c_int,
        out_data: *mut *const u8,
        out_len: *mut usize,
        out_is_idr: *mut c_int,
        out_convert_us: *mut u32,
        out_encode_us: *mut u32,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> c_int;

    fn pl_sw_enc_repeat_last_frame(
        enc: *mut PlSwEncoderOpaque,
        pts_us: i64,
        force_idr: c_int,
        out_data: *mut *const u8,
        out_len: *mut usize,
        out_is_idr: *mut c_int,
        out_encode_us: *mut u32,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> c_int;

    fn pl_sw_enc_encode_test_frame(
        enc: *mut PlSwEncoderOpaque,
        frame_index: u32,
        pts_us: i64,
        force_idr: c_int,
        out_data: *mut *const u8,
        out_len: *mut usize,
        out_is_idr: *mut c_int,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> c_int;

    fn pl_sw_enc_destroy(enc: *mut PlSwEncoderOpaque);
}

#[repr(C)]
struct PlSwEncoderOpaque {
    _private: [u8; 0],
}

/// Clean Linux GPU zero-copy encoder boundary.
///
/// Phase 1 ships `VaapiDmaBufEncoder` (VA-API DRM_PRIME_2 + VAEntrypointVideoProc + shared VADisplay
/// AVHWFramesContext borrow pool). Phase 2 plugs Vulkan Compute (4:4:4) / Vulkan Video / NVENC
/// CUDA-Vulkan interop behind this exact trait without touching PipeWire capture or `host-core`.
pub trait LinuxGpuEncoder {
    fn backend_label(&self) -> &'static str;
    fn render_node(&self) -> &str;
    fn encode_dmabuf(
        &mut self,
        desc: &PlDmaBufDesc,
        frame_id: u32,
        capture_ts_us: u64,
        force_idr: bool,
    ) -> Result<Option<EncodedPacket>, HostError>;
    /// Re-submit the encoder's already-converted GPU/YUV frame at a fresh timestamp for CFR pacing.
    fn repeat_last_frame(
        &mut self,
        frame_id: u32,
        capture_ts_us: u64,
        force_idr: bool,
    ) -> Result<Option<EncodedPacket>, HostError>;
    fn update_bitrate(&mut self, bitrate_kbps: u32) -> Result<(), HostError>;
}

fn codec_to_id(codec: VideoCodec) -> u32 {
    match codec {
        VideoCodec::H264 => 1,
        VideoCodec::Hevc => 2,
        VideoCodec::Av1 => 3,
    }
}

/// Probe all `/dev/dri/renderD*` nodes to find the GPU matching an incoming PipeWire DMA-BUF
/// (multi-GPU safe).
pub fn find_render_node_for_dmabuf(desc: &PlDmaBufDesc, codec: VideoCodec) -> Option<String> {
    let mut path_buf = [0 as c_char; 64];
    let rc = unsafe {
        pl_vaapi_find_render_node_for_dmabuf(
            desc as *const PlDmaBufDesc,
            codec_to_id(codec),
            path_buf.as_mut_ptr(),
            path_buf.len(),
        )
    };
    if rc == 0 {
        let s = unsafe { CStr::from_ptr(path_buf.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        if !s.is_empty() {
            return Some(s);
        }
    }
    None
}

/// RAII wrapper over the thin C99 VA-API zero-copy encoder shim (`PlVaapiEncoder`).
pub struct VaapiDmaBufEncoder {
    raw: *mut PlVaapiEncoderOpaque,
    codec: VideoCodec,
    render_node: String,
}

impl VaapiDmaBufEncoder {
    pub fn new(
        config: &StreamVideoConfig,
        explicit_render_node: Option<&str>,
    ) -> Result<Self, HostError> {
        let c_node = explicit_render_node
            .map(CString::new)
            .transpose()
            .map_err(|e| HostError::Encoder(e.to_string()))?;

        let cfg = PlVaapiEncoderConfig {
            width: config.width,
            height: config.height,
            fps: config.fps,
            bitrate_kbps: config.target_bitrate_kbps,
            codec_id: codec_to_id(config.codec),
            full_range: 0, // BT.709 / BT.2020 Limited matching VideoProc, VUI & WGSL Uniform
            hdr10: u32::from(config.color_space == ColorSpace::Bt2020Hdr10),
            chroma_444: u32::from(config.chroma == ChromaSubsampling::Yuv444),
            render_node: c_node.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
        };

        let mut err_buf = [0 as c_char; 512];
        let raw = unsafe { pl_vaapi_enc_create(&cfg, err_buf.as_mut_ptr(), err_buf.len()) };
        if raw.is_null() {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(HostError::Encoder(format!(
                "VA-API encoder init failed: {msg}"
            )));
        }

        let render_node = unsafe { CStr::from_ptr(pl_vaapi_enc_render_node(raw)) }
            .to_string_lossy()
            .into_owned();

        Ok(Self {
            raw,
            codec: config.codec,
            render_node,
        })
    }

    /// Encode a GPU-resident animated test pattern via real VA-API hardware encoder (for CI & latency bench).
    pub fn encode_test_frame(
        &mut self,
        frame_id: u32,
        capture_ts_us: u64,
        force_idr: bool,
    ) -> Result<Option<EncodedPacket>, HostError> {
        let mut out_ptr: *const u8 = ptr::null();
        let mut out_len: usize = 0;
        let mut out_is_idr: c_int = 0;
        let mut err_buf = [0 as c_char; 512];

        let t0 = Instant::now();
        let rc = unsafe {
            pl_vaapi_enc_encode_test_frame(
                self.raw,
                frame_id,
                capture_ts_us as i64,
                c_int::from(force_idr),
                &mut out_ptr,
                &mut out_len,
                &mut out_is_idr,
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        let encode_duration_us = t0.elapsed().as_micros() as u32;

        if rc < 0 {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(HostError::Encoder(msg));
        }
        if rc == 0 || out_ptr.is_null() || out_len == 0 {
            return Ok(None);
        }

        let bytes = unsafe { slice::from_raw_parts(out_ptr, out_len) };
        let is_idr = out_is_idr != 0;
        Ok(Some(EncodedPacket {
            stream_id: 0,
            frame_id,
            capture_ts_us,
            capture_duration_us: 0,
            convert_duration_us: 0,
            encode_duration_us,
            is_software_encoder: false,
            codec: self.codec,
            is_idr,
            has_codec_config: is_idr,
            payload: Bytes::copy_from_slice(bytes),
        }))
    }
}

impl LinuxGpuEncoder for VaapiDmaBufEncoder {
    fn backend_label(&self) -> &'static str {
        "vaapi-drm-prime2-zero-copy"
    }

    fn render_node(&self) -> &str {
        &self.render_node
    }

    fn encode_dmabuf(
        &mut self,
        desc: &PlDmaBufDesc,
        frame_id: u32,
        capture_ts_us: u64,
        force_idr: bool,
    ) -> Result<Option<EncodedPacket>, HostError> {
        let mut out_ptr: *const u8 = ptr::null();
        let mut out_len: usize = 0;
        let mut out_is_idr: c_int = 0;
        let mut err_buf = [0 as c_char; 512];

        let t0 = Instant::now();
        let rc = unsafe {
            pl_vaapi_enc_encode_dmabuf(
                self.raw,
                desc as *const PlDmaBufDesc,
                capture_ts_us as i64,
                c_int::from(force_idr),
                &mut out_ptr,
                &mut out_len,
                &mut out_is_idr,
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        let encode_duration_us = t0.elapsed().as_micros() as u32;

        if rc < 0 {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(HostError::Encoder(msg));
        }
        if rc == 0 || out_ptr.is_null() || out_len == 0 {
            return Ok(None);
        }

        let bytes = unsafe { slice::from_raw_parts(out_ptr, out_len) };
        let is_idr = out_is_idr != 0;
        Ok(Some(EncodedPacket {
            stream_id: 0,
            frame_id,
            capture_ts_us,
            capture_duration_us: 0,
            convert_duration_us: 0,
            encode_duration_us,
            is_software_encoder: false,
            codec: self.codec,
            is_idr,
            has_codec_config: is_idr,
            payload: Bytes::copy_from_slice(bytes),
        }))
    }

    fn repeat_last_frame(
        &mut self,
        frame_id: u32,
        capture_ts_us: u64,
        force_idr: bool,
    ) -> Result<Option<EncodedPacket>, HostError> {
        let mut out_ptr: *const u8 = ptr::null();
        let mut out_len: usize = 0;
        let mut out_is_idr: c_int = 0;
        let mut err_buf = [0 as c_char; 512];
        let t0 = Instant::now();
        let rc = unsafe {
            pl_vaapi_enc_repeat_last_frame(
                self.raw,
                capture_ts_us as i64,
                c_int::from(force_idr),
                &mut out_ptr,
                &mut out_len,
                &mut out_is_idr,
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        let encode_duration_us = t0.elapsed().as_micros() as u32;
        if rc < 0 {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(HostError::Encoder(msg));
        }
        if rc == 0 || out_ptr.is_null() || out_len == 0 {
            return Ok(None);
        }
        let bytes = unsafe { slice::from_raw_parts(out_ptr, out_len) };
        let is_idr = out_is_idr != 0;
        Ok(Some(EncodedPacket {
            stream_id: 0,
            frame_id,
            capture_ts_us,
            capture_duration_us: 0,
            convert_duration_us: 0,
            encode_duration_us,
            is_software_encoder: false,
            codec: self.codec,
            is_idr,
            has_codec_config: is_idr,
            payload: Bytes::copy_from_slice(bytes),
        }))
    }

    fn update_bitrate(&mut self, bitrate_kbps: u32) -> Result<(), HostError> {
        unsafe { pl_vaapi_enc_update_bitrate(self.raw, bitrate_kbps) };
        Ok(())
    }
}

impl Drop for VaapiDmaBufEncoder {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { pl_vaapi_enc_destroy(self.raw) };
            self.raw = ptr::null_mut();
        }
    }
}

pub fn probe_vaapi_capabilities() -> Vec<EncoderCapability> {
    let mut caps = Vec::new();
    for codec in [VideoCodec::Hevc, VideoCodec::Av1, VideoCodec::H264] {
        let probe_cfg = StreamVideoConfig {
            display_id: 0,
            width: 1280,
            height: 720,
            fps: 60,
            codec,
            chroma: ChromaSubsampling::Yuv420,
            color_space: ColorSpace::Bt709Sdr,
            target_bitrate_kbps: 10_000,
            intra_refresh: false,
            static_frame_downclock: false,
            constant_fps: false,
        };
        if let Ok(enc) = VaapiDmaBufEncoder::new(&probe_cfg, None) {
            let cid = codec_to_id(codec);
            let hw_hdr10 = unsafe { pl_vaapi_probe_profile(cid, 1, 0) != 0 };
            // Strictly honest hw_444 vs sw_444 probing (NEVER falsely reports hw_444 on AMD VCN 4!)
            let hw_444 = unsafe { pl_vaapi_probe_profile(cid, 0, 1) != 0 };
            let sw_444 = probe_sw_444_available(codec);
            caps.push(EncoderCapability {
                codec,
                max_width: 3840,
                max_height: 2160,
                max_fps: if codec == VideoCodec::Av1 { 120 } else { 240 },
                supports_yuv444: hw_444,
                supports_sw_yuv444: sw_444,
                supports_hdr10: hw_hdr10 && codec == VideoCodec::Hevc,
                hardware_accelerated: true,
                backend_label: format!("vaapi({})", enc.render_node()),
            });
        }
    }
    caps
}

fn probe_sw_444_available(codec: VideoCodec) -> bool {
    if !matches!(codec, VideoCodec::H264 | VideoCodec::Hevc) {
        return false;
    }
    let cfg = StreamVideoConfig {
        display_id: 0,
        width: 320,
        height: 180,
        fps: 30,
        codec,
        chroma: ChromaSubsampling::Yuv444,
        color_space: ColorSpace::Bt709Sdr,
        target_bitrate_kbps: 4_000,
        intra_refresh: false,
        static_frame_downclock: true,
        constant_fps: false,
    };
    SwFallbackEncoder::new(&cfg).is_ok()
}

/// Returns true iff hardware VA-API supports YUV 4:4:4 (`hw_444`) for `codec`.
pub fn has_hw_yuv444(codec: VideoCodec) -> bool {
    unsafe { pl_vaapi_probe_profile(codec_to_id(codec), 0, 1) != 0 }
}

/// Low-latency software fallback encoder (`libx264`/`libx265` zerolatency), used ONLY when no
/// hardware VA-API render node exists OR when `Studio 4:4:4` explicitly requests `SW 4:4:4 (Sharp Text)`.
pub struct SwFallbackEncoder {
    raw: *mut PlSwEncoderOpaque,
    codec: VideoCodec,
    backend_name: String,
}

impl SwFallbackEncoder {
    pub fn new(config: &StreamVideoConfig) -> Result<Self, HostError> {
        Self::new_tuned(config, &SwEncoderTuning::default())
    }

    pub fn new_tuned(
        config: &StreamVideoConfig,
        tuning: &SwEncoderTuning,
    ) -> Result<Self, HostError> {
        let cfg = PlVaapiEncoderConfig {
            width: config.width,
            height: config.height,
            fps: config.fps.min(60), // Power guardrail for SW encoding
            bitrate_kbps: config.target_bitrate_kbps,
            codec_id: codec_to_id(config.codec),
            full_range: 0,
            hdr10: 0,
            chroma_444: u32::from(config.chroma == ChromaSubsampling::Yuv444),
            render_node: ptr::null(),
        };
        let opts = PlSwEncoderOptions {
            preset_idx: match tuning.preset {
                SwEncoderPreset::Ultrafast => 0,
                SwEncoderPreset::Superfast => 1,
                SwEncoderPreset::Veryfast => 2,
            },
            threads: tuning.threads,
            rate_control: match tuning.rate_control {
                SwRateControl::Cbr => 0,
                SwRateControl::Vbr => 1,
                SwRateControl::Crf => 2,
            },
            crf: tuning.crf,
            vbv_ms: tuning.vbv_ms,
        };
        let mut err_buf = [0 as c_char; 512];
        let raw =
            unsafe { pl_sw_enc_create_tuned(&cfg, &opts, err_buf.as_mut_ptr(), err_buf.len()) };
        if raw.is_null() {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(HostError::Encoder(format!(
                "software fallback encoder init failed: {msg}"
            )));
        }
        let backend_name = unsafe { CStr::from_ptr(pl_sw_enc_backend_name(raw)) }
            .to_string_lossy()
            .into_owned();
        Ok(Self {
            raw,
            codec: config.codec,
            backend_name,
        })
    }

    pub fn encode_test_frame(
        &mut self,
        frame_id: u32,
        capture_ts_us: u64,
        force_idr: bool,
    ) -> Result<Option<EncodedPacket>, HostError> {
        let mut out_ptr: *const u8 = ptr::null();
        let mut out_len: usize = 0;
        let mut out_is_idr: c_int = 0;
        let mut err_buf = [0 as c_char; 512];

        let t0 = Instant::now();
        let rc = unsafe {
            pl_sw_enc_encode_test_frame(
                self.raw,
                frame_id,
                capture_ts_us as i64,
                c_int::from(force_idr),
                &mut out_ptr,
                &mut out_len,
                &mut out_is_idr,
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        let encode_duration_us = t0.elapsed().as_micros() as u32;
        if rc < 0 {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(HostError::Encoder(msg));
        }
        if rc == 0 || out_ptr.is_null() || out_len == 0 {
            return Ok(None);
        }
        let bytes = unsafe { slice::from_raw_parts(out_ptr, out_len) };
        let is_idr = out_is_idr != 0;
        Ok(Some(EncodedPacket {
            stream_id: 0,
            frame_id,
            capture_ts_us,
            capture_duration_us: 0,
            convert_duration_us: 0,
            encode_duration_us,
            is_software_encoder: true,
            codec: self.codec,
            is_idr,
            has_codec_config: is_idr,
            payload: Bytes::copy_from_slice(bytes),
        }))
    }
}

impl LinuxGpuEncoder for SwFallbackEncoder {
    fn backend_label(&self) -> &'static str {
        "sw-zerolatency-vm-fallback"
    }

    fn render_node(&self) -> &str {
        &self.backend_name
    }

    fn encode_dmabuf(
        &mut self,
        desc: &PlDmaBufDesc,
        frame_id: u32,
        capture_ts_us: u64,
        force_idr: bool,
    ) -> Result<Option<EncodedPacket>, HostError> {
        let mut out_ptr: *const u8 = ptr::null();
        let mut out_len: usize = 0;
        let mut out_is_idr: c_int = 0;
        let mut out_convert_us: u32 = 0;
        let mut out_encode_us: u32 = 0;
        let mut err_buf = [0 as c_char; 512];

        let t0 = Instant::now();
        let rc = unsafe {
            pl_sw_enc_encode_frame(
                self.raw,
                desc as *const PlDmaBufDesc,
                capture_ts_us as i64,
                c_int::from(force_idr),
                &mut out_ptr,
                &mut out_len,
                &mut out_is_idr,
                &mut out_convert_us,
                &mut out_encode_us,
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        let total_us = t0.elapsed().as_micros() as u32;
        if rc < 0 {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(HostError::Encoder(msg));
        }
        if rc == 0 || out_ptr.is_null() || out_len == 0 {
            return Ok(None);
        }
        let bytes = unsafe { slice::from_raw_parts(out_ptr, out_len) };
        let is_idr = out_is_idr != 0;
        let encode_us = if out_encode_us > 0 {
            out_encode_us
        } else {
            total_us.saturating_sub(out_convert_us)
        };
        Ok(Some(EncodedPacket {
            stream_id: 0,
            frame_id,
            capture_ts_us,
            capture_duration_us: 0,
            convert_duration_us: out_convert_us,
            encode_duration_us: encode_us,
            is_software_encoder: true,
            codec: self.codec,
            is_idr,
            has_codec_config: is_idr,
            payload: Bytes::copy_from_slice(bytes),
        }))
    }

    fn repeat_last_frame(
        &mut self,
        frame_id: u32,
        capture_ts_us: u64,
        force_idr: bool,
    ) -> Result<Option<EncodedPacket>, HostError> {
        let mut out_ptr: *const u8 = ptr::null();
        let mut out_len: usize = 0;
        let mut out_is_idr: c_int = 0;
        let mut out_encode_us: u32 = 0;
        let mut err_buf = [0 as c_char; 512];
        let t0 = Instant::now();
        let rc = unsafe {
            pl_sw_enc_repeat_last_frame(
                self.raw,
                capture_ts_us as i64,
                c_int::from(force_idr),
                &mut out_ptr,
                &mut out_len,
                &mut out_is_idr,
                &mut out_encode_us,
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        let total_us = t0.elapsed().as_micros() as u32;
        if rc < 0 {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(HostError::Encoder(msg));
        }
        if rc == 0 || out_ptr.is_null() || out_len == 0 {
            return Ok(None);
        }
        let bytes = unsafe { slice::from_raw_parts(out_ptr, out_len) };
        let is_idr = out_is_idr != 0;
        Ok(Some(EncodedPacket {
            stream_id: 0,
            frame_id,
            capture_ts_us,
            capture_duration_us: 0,
            convert_duration_us: 0,
            encode_duration_us: if out_encode_us > 0 {
                out_encode_us
            } else {
                total_us
            },
            is_software_encoder: true,
            codec: self.codec,
            is_idr,
            has_codec_config: is_idr,
            payload: Bytes::copy_from_slice(bytes),
        }))
    }

    fn update_bitrate(&mut self, bitrate_kbps: u32) -> Result<(), HostError> {
        unsafe { pl_sw_enc_update_bitrate(self.raw, bitrate_kbps) };
        Ok(())
    }
}

impl Drop for SwFallbackEncoder {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { pl_sw_enc_destroy(self.raw) };
            self.raw = ptr::null_mut();
        }
    }
}

/// Runtime-probed NVIDIA NVENC hardware encoder (`h264_nvenc` / `hevc_nvenc`, ULL/zerolatency),
/// strictly gated on `/dev/nvidia0` (zero compile-time CUDA dependency, zero overhead on AMD/Intel).
pub struct NvencEncoder {
    raw: *mut PlSwEncoderOpaque,
    codec: VideoCodec,
    backend_name: String,
}

impl NvencEncoder {
    pub fn new(config: &StreamVideoConfig) -> Result<Self, HostError> {
        let cfg = PlVaapiEncoderConfig {
            width: config.width,
            height: config.height,
            fps: config.fps,
            bitrate_kbps: config.target_bitrate_kbps,
            codec_id: codec_to_id(config.codec),
            full_range: 0,
            hdr10: u32::from(config.color_space == ColorSpace::Bt2020Hdr10),
            chroma_444: u32::from(config.chroma == ChromaSubsampling::Yuv444),
            render_node: ptr::null(),
        };
        let mut err_buf = [0 as c_char; 512];
        let raw = unsafe { pl_nvenc_enc_create(&cfg, err_buf.as_mut_ptr(), err_buf.len()) };
        if raw.is_null() {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(HostError::Encoder(format!(
                "NVENC hardware encoder init failed: {msg}"
            )));
        }
        let backend_name = unsafe { CStr::from_ptr(pl_sw_enc_backend_name(raw)) }
            .to_string_lossy()
            .into_owned();
        Ok(Self {
            raw,
            codec: config.codec,
            backend_name,
        })
    }

    pub fn encode_test_frame(
        &mut self,
        frame_id: u32,
        capture_ts_us: u64,
        force_idr: bool,
    ) -> Result<Option<EncodedPacket>, HostError> {
        let mut out_ptr: *const u8 = ptr::null();
        let mut out_len: usize = 0;
        let mut out_is_idr: c_int = 0;
        let mut err_buf = [0 as c_char; 512];

        let t0 = Instant::now();
        let rc = unsafe {
            pl_sw_enc_encode_test_frame(
                self.raw,
                frame_id,
                capture_ts_us as i64,
                c_int::from(force_idr),
                &mut out_ptr,
                &mut out_len,
                &mut out_is_idr,
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        let encode_duration_us = t0.elapsed().as_micros() as u32;
        if rc < 0 {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(HostError::Encoder(msg));
        }
        if rc == 0 || out_ptr.is_null() || out_len == 0 {
            return Ok(None);
        }
        let bytes = unsafe { slice::from_raw_parts(out_ptr, out_len) };
        let is_idr = out_is_idr != 0;
        Ok(Some(EncodedPacket {
            stream_id: 0,
            frame_id,
            capture_ts_us,
            capture_duration_us: 0,
            convert_duration_us: 0,
            encode_duration_us,
            is_software_encoder: false,
            codec: self.codec,
            is_idr,
            has_codec_config: is_idr,
            payload: Bytes::copy_from_slice(bytes),
        }))
    }
}

impl LinuxGpuEncoder for NvencEncoder {
    fn backend_label(&self) -> &'static str {
        "nvenc-ffmpeg-ull"
    }

    fn render_node(&self) -> &str {
        &self.backend_name
    }

    fn encode_dmabuf(
        &mut self,
        desc: &PlDmaBufDesc,
        frame_id: u32,
        capture_ts_us: u64,
        force_idr: bool,
    ) -> Result<Option<EncodedPacket>, HostError> {
        let mut out_ptr: *const u8 = ptr::null();
        let mut out_len: usize = 0;
        let mut out_is_idr: c_int = 0;
        let mut out_convert_us: u32 = 0;
        let mut out_encode_us: u32 = 0;
        let mut err_buf = [0 as c_char; 512];

        let t0 = Instant::now();
        let rc = unsafe {
            pl_sw_enc_encode_frame(
                self.raw,
                desc as *const PlDmaBufDesc,
                capture_ts_us as i64,
                c_int::from(force_idr),
                &mut out_ptr,
                &mut out_len,
                &mut out_is_idr,
                &mut out_convert_us,
                &mut out_encode_us,
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        let total_us = t0.elapsed().as_micros() as u32;
        if rc < 0 {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(HostError::Encoder(msg));
        }
        if rc == 0 || out_ptr.is_null() || out_len == 0 {
            return Ok(None);
        }
        let bytes = unsafe { slice::from_raw_parts(out_ptr, out_len) };
        let is_idr = out_is_idr != 0;
        let encode_us = if out_encode_us > 0 {
            out_encode_us
        } else {
            total_us.saturating_sub(out_convert_us)
        };
        Ok(Some(EncodedPacket {
            stream_id: 0,
            frame_id,
            capture_ts_us,
            capture_duration_us: 0,
            convert_duration_us: out_convert_us,
            encode_duration_us: encode_us,
            is_software_encoder: false,
            codec: self.codec,
            is_idr,
            has_codec_config: is_idr,
            payload: Bytes::copy_from_slice(bytes),
        }))
    }

    fn repeat_last_frame(
        &mut self,
        frame_id: u32,
        capture_ts_us: u64,
        force_idr: bool,
    ) -> Result<Option<EncodedPacket>, HostError> {
        let mut out_ptr: *const u8 = ptr::null();
        let mut out_len: usize = 0;
        let mut out_is_idr: c_int = 0;
        let mut out_encode_us: u32 = 0;
        let mut err_buf = [0 as c_char; 512];
        let t0 = Instant::now();
        let rc = unsafe {
            pl_sw_enc_repeat_last_frame(
                self.raw,
                capture_ts_us as i64,
                c_int::from(force_idr),
                &mut out_ptr,
                &mut out_len,
                &mut out_is_idr,
                &mut out_encode_us,
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        let total_us = t0.elapsed().as_micros() as u32;
        if rc < 0 {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(HostError::Encoder(msg));
        }
        if rc == 0 || out_ptr.is_null() || out_len == 0 {
            return Ok(None);
        }
        let bytes = unsafe { slice::from_raw_parts(out_ptr, out_len) };
        let is_idr = out_is_idr != 0;
        Ok(Some(EncodedPacket {
            stream_id: 0,
            frame_id,
            capture_ts_us,
            capture_duration_us: 0,
            convert_duration_us: 0,
            encode_duration_us: if out_encode_us > 0 {
                out_encode_us
            } else {
                total_us
            },
            is_software_encoder: false,
            codec: self.codec,
            is_idr,
            has_codec_config: is_idr,
            payload: Bytes::copy_from_slice(bytes),
        }))
    }

    fn update_bitrate(&mut self, bitrate_kbps: u32) -> Result<(), HostError> {
        unsafe { pl_sw_enc_update_bitrate(self.raw, bitrate_kbps) };
        Ok(())
    }
}

impl Drop for NvencEncoder {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { pl_sw_enc_destroy(self.raw) };
            self.raw = ptr::null_mut();
        }
    }
}

/// Probe runtime FFmpeg NVENC availability when `/dev/nvidia0` is present.
pub fn probe_nvenc_capabilities() -> Vec<EncoderCapability> {
    if !std::path::Path::new("/dev/nvidia0").exists() {
        return Vec::new();
    }
    let mut caps = Vec::new();
    for codec in [VideoCodec::Av1, VideoCodec::Hevc, VideoCodec::H264] {
        if unsafe { pl_nvenc_probe_codec(codec_to_id(codec)) != 0 } {
            let sw_444 = probe_sw_444_available(codec);
            caps.push(EncoderCapability {
                codec,
                max_width: 3840,
                max_height: 2160,
                max_fps: 240,
                supports_yuv444: codec != VideoCodec::Av1,
                supports_sw_yuv444: sw_444,
                supports_hdr10: matches!(codec, VideoCodec::Hevc | VideoCodec::Av1),
                hardware_accelerated: true,
                backend_label: format!(
                    "nvenc({})",
                    match codec {
                        VideoCodec::Av1 => "av1_nvenc",
                        VideoCodec::Hevc => "hevc_nvenc",
                        VideoCodec::H264 => "h264_nvenc",
                    }
                ),
            });
        }
    }
    caps
}

pub fn probe_sw_capabilities() -> Vec<EncoderCapability> {
    let mut caps = Vec::new();
    // Prefer H.264 (libx264 ultrafast zerolatency) first on software-only VMs for lowest CPU load!
    for codec in [VideoCodec::H264, VideoCodec::Hevc] {
        let probe_cfg = StreamVideoConfig {
            display_id: 0,
            width: 1280,
            height: 720,
            fps: 60,
            codec,
            chroma: prismlink_media_common::ChromaSubsampling::Yuv420,
            color_space: prismlink_media_common::ColorSpace::Bt709Sdr,
            target_bitrate_kbps: 10_000,
            intra_refresh: false,
            static_frame_downclock: false,
            constant_fps: false,
        };
        if let Ok(enc) = SwFallbackEncoder::new(&probe_cfg) {
            let sw_444 = probe_sw_444_available(codec);
            caps.push(EncoderCapability {
                codec,
                max_width: 2560,
                max_height: 1600,
                max_fps: 60,
                supports_yuv444: false,
                supports_sw_yuv444: sw_444,
                supports_hdr10: false,
                hardware_accelerated: false,
                backend_label: enc.render_node().to_owned(),
            });
        }
    }
    caps
}

#[cfg(test)]
mod tests {
    use super::*;
    use prismlink_media_common::{ChromaSubsampling, ColorSpace};

    #[test]
    fn real_vaapi_hardware_1440p_encode_low_latency_inline_sps_pps_and_forced_idr() {
        // Verify real VA-API hardware encode on local GPU (skips cleanly only if no /dev/dri/renderD* exists)
        if !std::path::Path::new("/dev/dri/renderD128").exists() {
            return;
        }
        let cfg = StreamVideoConfig {
            display_id: 0,
            width: 2560,
            height: 1440,
            fps: 120,
            codec: VideoCodec::Hevc,
            chroma: ChromaSubsampling::Yuv420,
            color_space: ColorSpace::Bt709Sdr,
            target_bitrate_kbps: 60_000,
            intra_refresh: false,
            static_frame_downclock: false,
            constant_fps: false,
        };
        let mut enc = VaapiDmaBufEncoder::new(&cfg, None).expect("VA-API HEVC encoder init");
        assert!(enc.render_node().starts_with("/dev/dri/renderD"));

        // Frame 1 (forced IDR): single frame in -> single Annex-B IDR out with inline VPS/SPS/PPS!
        let p1 = enc
            .encode_test_frame(1, 0, true)
            .unwrap()
            .expect("zero-buffering async_depth=1 must emit frame 1 immediately");
        assert!(p1.is_idr);
        assert!(
            p1.payload.starts_with(&[0x00, 0x00, 0x00, 0x01])
                || p1.payload.starts_with(&[0x00, 0x00, 0x01]),
            "must emit Annex-B start code"
        );

        // Frame 2 (P-frame)
        let p2 = enc
            .encode_test_frame(2, 8_333, false)
            .unwrap()
            .expect("frame 2 must emit immediately (max_b_frames=0)");
        assert!(!p2.is_idr);

        // Frame 3 (PLI forced IDR via AV_PICTURE_TYPE_I + AV_FRAME_FLAG_KEY)
        let p3 = enc
            .encode_test_frame(3, 16_666, true)
            .unwrap()
            .expect("forced IDR frame 3 must emit immediately");
        assert!(p3.is_idr, "PLI force_idr must produce an IDR frame");
    }

    #[test]
    fn sw_fallback_encoder_low_latency_h264_and_rgb32_roundtrip() {
        let cfg = StreamVideoConfig {
            display_id: 0,
            width: 640,
            height: 360,
            fps: 60,
            codec: VideoCodec::H264,
            chroma: ChromaSubsampling::Yuv420,
            color_space: ColorSpace::Bt709Sdr,
            target_bitrate_kbps: 5_000,
            intra_refresh: false,
            static_frame_downclock: false,
            constant_fps: false,
        };
        let mut enc = SwFallbackEncoder::new(&cfg).expect("libx264 sw encoder init");
        // Fill a 640x360 BGRX buffer with bright blue-white pixels
        let mut buf = vec![0u8; 640 * 360 * 4];
        for px in buf.as_chunks_mut::<4>().0 {
            px[0] = 255; // B
            px[1] = 128; // G
            px[2] = 32; // R
            px[3] = 255; // X
        }
        let desc = PlDmaBufDesc {
            width: 640,
            height: 360,
            drm_fourcc: 0x3432_5258, // DRM_FORMAT_XRGB8888
            num_planes: 1,
            modifier: 0,
            fds: [-1; 4],
            offsets: [0; 4],
            strides: [640 * 4, 0, 0, 0],
            sizes: [buf.len() as u32, 0, 0, 0],
            data_type: 2,
            _pad: 0,
            cpu_ptr: buf.as_ptr(),
            cpu_ptrs: [buf.as_ptr(), ptr::null(), ptr::null(), ptr::null()],
        };
        let p1 = enc
            .encode_dmabuf(&desc, 1, 0, true)
            .unwrap()
            .expect("zerolatency libx264 must emit frame 1 immediately");
        assert!(p1.is_idr);
        assert!(p1.payload.starts_with(&[0x00, 0x00, 0x00, 0x01]));
        let p2 = enc
            .encode_dmabuf(&desc, 2, 16_666, false)
            .unwrap()
            .expect("zerolatency libx264 must emit frame 2 immediately");
        assert!(!p2.is_idr);
        let p3 = enc
            .repeat_last_frame(3, 33_333, false)
            .unwrap()
            .expect("CFR repeat_last_frame must re-encode cached YUV frame immediately");
        assert_eq!(p3.frame_id, 3);
        assert!(!p3.payload.is_empty());

        // Also verify manual libx265 (HEVC) tuned with superfast + CRF works cleanly for no-GPU VMs!
        let hevc_cfg = StreamVideoConfig {
            codec: VideoCodec::Hevc,
            ..cfg
        };
        let tuning = SwEncoderTuning {
            forced_encoder: prismlink_media_common::ForcedEncoder::SwX265,
            preset: SwEncoderPreset::Superfast,
            threads: 4,
            rate_control: SwRateControl::Crf,
            crf: 26,
            vbv_ms: 60,
            ..SwEncoderTuning::default()
        };
        if let Ok(mut x265) = SwFallbackEncoder::new_tuned(&hevc_cfg, &tuning) {
            assert!(x265.render_node().contains("libx265/superfast"));
            let h1 = x265
                .encode_dmabuf(&desc, 1, 0, true)
                .unwrap()
                .expect("zerolatency libx265 must emit IDR frame 1 immediately");
            assert!(h1.is_idr);
            assert!(
                h1.payload.starts_with(&[0x00, 0x00, 0x00, 0x01])
                    || h1.payload.starts_with(&[0x00, 0x00, 0x01]),
                "libx265 must emit Annex-B inline VPS/SPS/PPS start code"
            );
        }
    }

    #[test]
    fn real_vaapi_hdr10_p010_av1_and_sw_444_sharp_text_encode() {
        // 1. SW 4:4:4 (Sharp Text) libx264 high444 test (runs everywhere!)
        let sw444_cfg = StreamVideoConfig {
            display_id: 0,
            width: 640,
            height: 360,
            fps: 60,
            codec: VideoCodec::H264,
            chroma: ChromaSubsampling::Yuv444,
            color_space: ColorSpace::Bt709Sdr,
            target_bitrate_kbps: 8_000,
            intra_refresh: false,
            static_frame_downclock: true,
            constant_fps: false,
        };
        let mut sw444 = SwFallbackEncoder::new(&sw444_cfg).expect("SW 4:4:4 high444 init");
        assert!(sw444.render_node().contains("sw-444-sharp"));
        let p444 = sw444
            .encode_test_frame(1, 0, true)
            .unwrap()
            .expect("SW 4:4:4 must emit IDR immediately");
        assert!(p444.is_idr);

        // 2. Real GPU hardware tests (skip cleanly only when no /dev/dri/renderD128 exists)
        if !std::path::Path::new("/dev/dri/renderD128").exists() {
            return;
        }
        let caps = probe_vaapi_capabilities();
        if let Some(hevc) = caps.iter().find(|c| c.codec == VideoCodec::Hevc) {
            assert!(hevc.hardware_accelerated);
            assert!(hevc.supports_sw_yuv444);
            // If GPU reports HDR10 (VAProfileHEVCMain10, e.g. AMD 780M), run real 10-bit P010 HW encode!
            if hevc.supports_hdr10 {
                let hdr_cfg = StreamVideoConfig {
                    display_id: 0,
                    width: 1920,
                    height: 1080,
                    fps: 60,
                    codec: VideoCodec::Hevc,
                    chroma: ChromaSubsampling::Yuv420,
                    color_space: ColorSpace::Bt2020Hdr10,
                    target_bitrate_kbps: 40_000,
                    intra_refresh: false,
                    static_frame_downclock: false,
                    constant_fps: false,
                };
                let mut hdr_enc =
                    VaapiDmaBufEncoder::new(&hdr_cfg, None).expect("VA-API HEVC Main10 HDR10 init");
                let pkt = hdr_enc
                    .encode_test_frame(1, 0, true)
                    .unwrap()
                    .expect("HDR10 P010 IDR frame must emit immediately");
                assert!(pkt.is_idr);
            }
        }
        if caps.iter().any(|c| c.codec == VideoCodec::Av1) {
            let av1_cfg = StreamVideoConfig {
                display_id: 0,
                width: 1920,
                height: 1080,
                fps: 60,
                codec: VideoCodec::Av1,
                chroma: ChromaSubsampling::Yuv420,
                color_space: ColorSpace::Bt709Sdr,
                target_bitrate_kbps: 30_000,
                intra_refresh: false,
                static_frame_downclock: false,
                constant_fps: false,
            };
            let mut av1_enc = VaapiDmaBufEncoder::new(&av1_cfg, None).expect("VA-API AV1 init");
            let pkt = av1_enc
                .encode_test_frame(1, 0, true)
                .unwrap()
                .expect("AV1 IDR frame must emit immediately");
            assert!(pkt.is_idr);
            assert!(!pkt.payload.is_empty());
        }
    }

    #[test]
    fn nvenc_probe_returns_cleanly_without_panic() {
        let caps = probe_nvenc_capabilities();
        if !std::path::Path::new("/dev/nvidia0").exists() {
            assert!(caps.is_empty());
        }
    }
}
