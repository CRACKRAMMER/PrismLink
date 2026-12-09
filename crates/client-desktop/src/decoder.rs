use std::ffi::{CStr, c_char, c_int};
use std::ptr;
use std::slice;
use std::time::Instant;

use prismlink_client_core::DecoderPreference;
use prismlink_media_common::VideoCodec;
use tracing::warn;

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct PlDecodedDmaBufInfo {
    pub width: u32,
    pub height: u32,
    pub drm_fourcc: u32,
    pub num_objects: u32,
    pub num_layers: u32,
    pub object_fds: [i32; 4],
    pub object_modifiers: [u64; 4],
    pub object_sizes: [u32; 4],
    pub layer_formats: [u32; 4],
    pub layer_num_planes: [u32; 4],
    pub layer_object_idx: [[u32; 4]; 4],
    pub layer_offsets: [[u32; 4]; 4],
    pub layer_pitches: [[u32; 4]; 4],
}

#[repr(C)]
struct PlDecodedPlanesInfo {
    width: u32,
    height: u32,
    pixel_layout: u32,
    plane0_ptr: *const u8,
    plane0_stride: u32,
    plane1_ptr: *const u8,
    plane1_stride: u32,
    plane2_ptr: *const u8,
    plane2_stride: u32,
}

#[repr(C)]
struct PlDecodedFrameOpaque {
    _private: [u8; 0],
}

#[repr(C)]
struct PlVideoDecoderOpaque {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn pl_dec_create(
        codec_id: u32,
        backend_mode: c_int,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> *mut PlVideoDecoderOpaque;

    fn pl_dec_backend_name(dec: *const PlVideoDecoderOpaque) -> *const c_char;

    fn pl_dec_decode_packet(
        dec: *mut PlVideoDecoderOpaque,
        data: *const u8,
        len: usize,
        pts_us: i64,
        want_drm_prime: c_int,
        out_frame: *mut *mut PlDecodedFrameOpaque,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> c_int;

    fn pl_dec_frame_map_planes(
        frame: *mut PlDecodedFrameOpaque,
        out_planes: *mut PlDecodedPlanesInfo,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> c_int;

    fn pl_dec_frame_width(frame: *const PlDecodedFrameOpaque) -> u32;
    fn pl_dec_frame_height(frame: *const PlDecodedFrameOpaque) -> u32;
    fn pl_dec_frame_color_matrix(frame: *const PlDecodedFrameOpaque) -> u32;
    fn pl_dec_frame_full_range(frame: *const PlDecodedFrameOpaque) -> u32;
    fn pl_dec_frame_transfer_fn(frame: *const PlDecodedFrameOpaque) -> u32;
    fn pl_dec_frame_pixel_layout(frame: *const PlDecodedFrameOpaque) -> u32;
    fn pl_dec_frame_has_drm_prime(frame: *const PlDecodedFrameOpaque) -> u32;
    fn pl_dec_frame_drm_info(frame: *const PlDecodedFrameOpaque) -> *const PlDecodedDmaBufInfo;
    fn pl_dec_flush_buffers(dec: *mut PlVideoDecoderOpaque);
    fn pl_dec_frame_release(frame: *mut PlDecodedFrameOpaque);
    fn pl_dec_destroy(dec: *mut PlVideoDecoderOpaque);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMatrix {
    Bt709 = 0,
    Bt2020 = 1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferFn {
    SdrBt709 = 0,
    Hdr10Pq = 1,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelLayout {
    Nv12 = 0,
    P010 = 1,
    Yuv444p = 2,
    Yuv420p = 3,
}

/// Borrowed multi-plane video frame view valid strictly for the lifetime of `DecodedVideoFrame`.
pub struct MappedPlanesView<'a> {
    pub width: u32,
    pub height: u32,
    pub layout: PixelLayout,
    pub plane0: &'a [u8],
    pub plane0_stride: u32,
    pub plane1: &'a [u8],
    pub plane1_stride: u32,
    pub plane2: Option<(&'a [u8], u32)>,
}

/// RAII handle to one decoded hardware/software `AVFrame`.
///
/// Ownership guarantee: any exported `AVDRMFrameDescriptor` (DMA-BUF fd) remains strictly alive
/// for as long as this `DecodedVideoFrame` exists, and is freed cleanly via `av_frame_free` on `Drop`
/// ONLY after GPU sampling completes (pinned via `queue.on_submitted_work_done`).
pub struct DecodedVideoFrame {
    raw: *mut PlDecodedFrameOpaque,
    pub decode_duration_us: u32,
}

// `PlDecodedFrameOpaque` owns its self-contained AVFrame refcounts safely across threads.
unsafe impl Send for DecodedVideoFrame {}
unsafe impl Sync for DecodedVideoFrame {}

impl DecodedVideoFrame {
    pub fn width(&self) -> u32 {
        unsafe { pl_dec_frame_width(self.raw) }
    }

    pub fn height(&self) -> u32 {
        unsafe { pl_dec_frame_height(self.raw) }
    }

    pub fn color_matrix(&self) -> ColorMatrix {
        match unsafe { pl_dec_frame_color_matrix(self.raw) } {
            1 => ColorMatrix::Bt2020,
            _ => ColorMatrix::Bt709,
        }
    }

    pub fn full_range(&self) -> bool {
        unsafe { pl_dec_frame_full_range(self.raw) != 0 }
    }

    pub fn transfer_fn(&self) -> TransferFn {
        match unsafe { pl_dec_frame_transfer_fn(self.raw) } {
            1 => TransferFn::Hdr10Pq,
            _ => TransferFn::SdrBt709,
        }
    }

    pub fn pixel_layout(&self) -> PixelLayout {
        match unsafe { pl_dec_frame_pixel_layout(self.raw) } {
            1 => PixelLayout::P010,
            2 => PixelLayout::Yuv444p,
            3 => PixelLayout::Yuv420p,
            _ => PixelLayout::Nv12,
        }
    }

    /// Returns the zero-copy Linux `DRM_PRIME` DMA-BUF descriptor if available on this frame.
    pub fn drm_prime_info(&self) -> Option<PlDecodedDmaBufInfo> {
        if unsafe { pl_dec_frame_has_drm_prime(self.raw) } == 0 {
            return None;
        }
        let ptr = unsafe { pl_dec_frame_drm_info(self.raw) };
        if ptr.is_null() {
            None
        } else {
            Some(unsafe { *ptr })
        }
    }

    /// Map CPU-uploadable planes (`NV12`, `P010`, or `YUV444P`).
    pub fn map_planes(&mut self) -> Result<MappedPlanesView<'_>, String> {
        let mut info = PlDecodedPlanesInfo {
            width: 0,
            height: 0,
            pixel_layout: 0,
            plane0_ptr: ptr::null(),
            plane0_stride: 0,
            plane1_ptr: ptr::null(),
            plane1_stride: 0,
            plane2_ptr: ptr::null(),
            plane2_stride: 0,
        };
        let mut err_buf = [0 as c_char; 512];
        let rc = unsafe {
            pl_dec_frame_map_planes(self.raw, &mut info, err_buf.as_mut_ptr(), err_buf.len())
        };
        if rc < 0 {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(msg);
        }
        let layout = match info.pixel_layout {
            1 => PixelLayout::P010,
            2 => PixelLayout::Yuv444p,
            3 => PixelLayout::Yuv420p,
            _ => PixelLayout::Nv12,
        };
        if info.width < 2
            || info.height < 2
            || info.plane0_ptr.is_null()
            || info.plane1_ptr.is_null()
            || info.plane0_stride == 0
            || info.plane1_stride == 0
        {
            return Err("invalid decoded plane pointer or dimensions".into());
        }
        let p0_len = (info.plane0_stride as usize)
            .checked_mul(info.height as usize)
            .ok_or_else(|| "plane 0 size overflow".to_owned())?;
        let p1_rows = if layout == PixelLayout::Yuv444p {
            info.height as usize
        } else {
            (info.height as usize).div_ceil(2)
        };
        let p1_len = (info.plane1_stride as usize)
            .checked_mul(p1_rows)
            .ok_or_else(|| "plane 1 size overflow".to_owned())?;
        let plane0 = unsafe { slice::from_raw_parts(info.plane0_ptr, p0_len) };
        let plane1 = unsafe { slice::from_raw_parts(info.plane1_ptr, p1_len) };
        let plane2 = if matches!(layout, PixelLayout::Yuv444p | PixelLayout::Yuv420p) {
            if info.plane2_ptr.is_null() || info.plane2_stride == 0 {
                return Err("3-plane decoded frame missing plane 2".into());
            }
            let p2_rows = if layout == PixelLayout::Yuv444p {
                info.height as usize
            } else {
                (info.height as usize).div_ceil(2)
            };
            let p2_len = (info.plane2_stride as usize)
                .checked_mul(p2_rows)
                .ok_or_else(|| "plane 2 size overflow".to_owned())?;
            Some((
                unsafe { slice::from_raw_parts(info.plane2_ptr, p2_len) },
                info.plane2_stride,
            ))
        } else {
            None
        };
        Ok(MappedPlanesView {
            width: info.width,
            height: info.height,
            layout,
            plane0,
            plane0_stride: info.plane0_stride,
            plane1,
            plane1_stride: info.plane1_stride,
            plane2,
        })
    }
}

impl Drop for DecodedVideoFrame {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { pl_dec_frame_release(self.raw) };
            self.raw = ptr::null_mut();
        }
    }
}

/// RAII low-latency `libavcodec` hardware/software decoder (`AV_CODEC_FLAG_LOW_DELAY`,
/// `thread_count = 1`, NO `FF_THREAD_FRAME`).
///
/// Automatically falls back to symmetric low-delay software decode (`sw-low-delay`) if the GPU
/// hardware decoder rejects a 4:4:4 profile bitstream so the user never sees a black screen.
pub struct VideoDecoder {
    raw: *mut PlVideoDecoderOpaque,
    codec: VideoCodec,
    pref: DecoderPreference,
    want_drm_prime: bool,
    consecutive_hw_errors: u32,
    hw_recovery_count: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HwIdrFailurePolicy {
    RecoverHardware,
    FallbackSoftware,
}

fn decide_hw_idr_failure_policy(consecutive_idr_errors: u32) -> HwIdrFailurePolicy {
    // Require 3 consecutive distinct IDR failures before permanently downgrading a hardware
    // decoder (VideoToolbox / VA-API / D3D11) to CPU software decode. On strikes 1-2 we flush
    // and recreate the same hardware decoder to self-heal transient loss/wake errors.
    if consecutive_idr_errors >= 3 {
        HwIdrFailurePolicy::FallbackSoftware
    } else {
        HwIdrFailurePolicy::RecoverHardware
    }
}

unsafe impl Send for VideoDecoder {}

impl VideoDecoder {
    pub fn new(codec: VideoCodec, pref: DecoderPreference) -> Result<Self, String> {
        let raw = Self::create_raw(codec, pref)?;
        Ok(Self {
            raw,
            codec,
            pref,
            want_drm_prime: true,
            consecutive_hw_errors: 0,
            hw_recovery_count: 0,
        })
    }

    /// Flush internal libavcodec / VideoToolbox DPB reference buffers cleanly before a recovery IDR.
    pub fn flush_buffers(&mut self) {
        if !self.raw.is_null() {
            unsafe { pl_dec_flush_buffers(self.raw) };
        }
    }

    /// Take and reset the count of hardware decoder self-heal recreations since last read.
    pub fn take_hw_recoveries(&mut self) -> u64 {
        std::mem::take(&mut self.hw_recovery_count)
    }

    /// Skip `av_hwframe_map(DRM_PRIME)` when renderer is in GL compatibility or latched CPU upload mode.
    pub fn set_want_drm_prime(&mut self, want: bool) {
        self.want_drm_prime = want;
    }

    fn pref_to_c_mode(pref: DecoderPreference) -> c_int {
        match pref {
            DecoderPreference::Auto => 0,
            DecoderPreference::Vaapi => 1,
            DecoderPreference::Vulkan => 2,
            DecoderPreference::Software => 3,
        }
    }

    fn create_raw(
        codec: VideoCodec,
        pref: DecoderPreference,
    ) -> Result<*mut PlVideoDecoderOpaque, String> {
        let codec_id = match codec {
            VideoCodec::H264 => 1,
            VideoCodec::Hevc => 2,
            VideoCodec::Av1 => 3,
        };
        let mut err_buf = [0 as c_char; 512];
        let raw = unsafe {
            pl_dec_create(
                codec_id,
                Self::pref_to_c_mode(pref),
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        if raw.is_null() {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(format!("libavcodec decoder init failed: {msg}"));
        }
        Ok(raw)
    }

    pub fn backend_name(&self) -> String {
        unsafe { CStr::from_ptr(pl_dec_backend_name(self.raw)) }
            .to_string_lossy()
            .into_owned()
    }

    pub fn codec(&self) -> VideoCodec {
        self.codec
    }

    pub fn decode_packet(
        &mut self,
        annexb_payload: &[u8],
        pts_us: i64,
        is_idr: bool,
    ) -> Result<Option<DecodedVideoFrame>, String> {
        match self.decode_once(annexb_payload, pts_us) {
            Ok(frame) => {
                self.consecutive_hw_errors = 0;
                Ok(frame)
            }
            Err(err) => {
                // Hardware self-heal before ever downgrading to CPU software decode:
                // - On a non-IDR P-frame error: flush DPB and let the caller wait for a fresh PLI IDR.
                // - On IDR strikes 1-2: recreate the SAME hardware decoder instance and retry once
                //   so transient VideoToolbox/driver glitches self-heal in hardware instead of
                //   permanently downgrading to CPU software decode for the rest of the session.
                // - On IDR strike >= 3 (e.g. genuine unsupported 4:4:4 profile on HW): switch to
                //   symmetric low-delay software decoder so the screen never stays black.
                if self.pref != DecoderPreference::Software && is_idr {
                    self.consecutive_hw_errors = self.consecutive_hw_errors.saturating_add(1);
                    match decide_hw_idr_failure_policy(self.consecutive_hw_errors) {
                        HwIdrFailurePolicy::RecoverHardware => {
                            if let Ok(rebuilt_hw) = Self::create_raw(self.codec, self.pref) {
                                warn!(
                                    codec = ?self.codec,
                                    pref = ?self.pref,
                                    strike = self.consecutive_hw_errors,
                                    hw_err = %err,
                                    "HW decoder IDR error; recreating hardware decoder instance to self-heal"
                                );
                                unsafe { pl_dec_destroy(self.raw) };
                                self.raw = rebuilt_hw;
                                self.hw_recovery_count = self.hw_recovery_count.saturating_add(1);
                                if let Ok(frame) = self.decode_once(annexb_payload, pts_us) {
                                    self.consecutive_hw_errors = 0;
                                    return Ok(frame);
                                }
                            } else {
                                self.flush_buffers();
                            }
                        }
                        HwIdrFailurePolicy::FallbackSoftware => {
                            if let Ok(sw_raw) =
                                Self::create_raw(self.codec, DecoderPreference::Software)
                            {
                                warn!(
                                    codec = ?self.codec,
                                    prev_pref = ?self.pref,
                                    strikes = self.consecutive_hw_errors,
                                    hw_err = %err,
                                    "HW decoder rejected 3 consecutive IDRs (e.g. unsupported 4:4:4 profile); switching to symmetric sw-low-delay decoder"
                                );
                                unsafe { pl_dec_destroy(self.raw) };
                                self.raw = sw_raw;
                                self.pref = DecoderPreference::Software;
                                self.consecutive_hw_errors = 0;
                                return self.decode_once(annexb_payload, pts_us);
                            }
                        }
                    }
                } else {
                    self.flush_buffers();
                }
                Err(err)
            }
        }
    }

    fn decode_once(
        &mut self,
        annexb_payload: &[u8],
        pts_us: i64,
    ) -> Result<Option<DecodedVideoFrame>, String> {
        let mut out_frame: *mut PlDecodedFrameOpaque = ptr::null_mut();
        let mut err_buf = [0 as c_char; 512];

        let t0 = Instant::now();
        let rc = unsafe {
            pl_dec_decode_packet(
                self.raw,
                annexb_payload.as_ptr(),
                annexb_payload.len(),
                pts_us,
                c_int::from(self.want_drm_prime),
                &mut out_frame,
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        let decode_duration_us = t0.elapsed().as_micros() as u32;

        if rc < 0 {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(msg);
        }
        if rc == 0 || out_frame.is_null() {
            return Ok(None);
        }
        Ok(Some(DecodedVideoFrame {
            raw: out_frame,
            decode_duration_us,
        }))
    }
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { pl_dec_destroy(self.raw) };
            self.raw = ptr::null_mut();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hw_idr_failure_policy_recovers_hardware_twice_before_sw_fallback() {
        assert_eq!(
            decide_hw_idr_failure_policy(1),
            HwIdrFailurePolicy::RecoverHardware
        );
        assert_eq!(
            decide_hw_idr_failure_policy(2),
            HwIdrFailurePolicy::RecoverHardware
        );
        assert_eq!(
            decide_hw_idr_failure_policy(3),
            HwIdrFailurePolicy::FallbackSoftware
        );
        assert_eq!(
            decide_hw_idr_failure_policy(5),
            HwIdrFailurePolicy::FallbackSoftware
        );
    }
}
