//! DRM/KMS zero-copy DMA-BUF screen capture pipeline for Linux SDDM / pre-login greeter mode.
//!
//! Runs directly against `/dev/dri/card*` via the thin C99 `drm_kms_shim.c` (`drmModeGetFB2` ->
//! `drmPrimeHandleToFD`, with safe `drmModeGetFB` + `MAP_DUMB` fallback on VMs), feeding existing
//! `VaapiDmaBufEncoder` / `NvencEncoder` / `SwFallbackEncoder` cleanly with zero Wayland/PipeWire
//! dependency.

use std::ffi::{CStr, CString, c_char, c_int};
use std::ptr;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use prismlink_host_core::{HostError, PipelineStep, VideoPipeline, VideoPipelineFactory};
use prismlink_media_common::{
    DisplayInfo, EncoderCapability, StreamVideoConfig, SwEncoderTuning, VideoCodec,
};
use tracing::{info, warn};

use crate::encoder::{
    LinuxGpuEncoder, NvencEncoder, PlDmaBufDesc, SwFallbackEncoder, VaapiDmaBufEncoder,
    find_render_node_for_dmabuf, probe_nvenc_capabilities, probe_sw_capabilities,
    probe_vaapi_capabilities,
};

#[repr(C)]
struct PlDrmKmsCaptureOpaque {
    _private: [u8; 0],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct PlDrmCrtcInfo {
    display_id: u32,
    crtc_id: u32,
    width: u32,
    height: u32,
    refresh_mhz: u32,
    name: [c_char; 64],
}

impl Default for PlDrmCrtcInfo {
    fn default() -> Self {
        Self {
            display_id: 0,
            crtc_id: 0,
            width: 0,
            height: 0,
            refresh_mhz: 60_000,
            name: [0; 64],
        }
    }
}

unsafe extern "C" {
    fn pl_drm_kms_open(
        card_path_opt: *const c_char,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> *mut PlDrmKmsCaptureOpaque;

    fn pl_drm_kms_card_path(cap: *const PlDrmKmsCaptureOpaque) -> *const c_char;

    fn pl_drm_kms_list_crtcs(
        cap: *mut PlDrmKmsCaptureOpaque,
        out_list: *mut PlDrmCrtcInfo,
        max_count: u32,
    ) -> c_int;

    fn pl_drm_kms_grab_frame(
        cap: *mut PlDrmKmsCaptureOpaque,
        display_index: u32,
        out_desc: *mut PlDmaBufDesc,
        out_owned_fds: *mut i32,
        out_num_owned_fds: *mut u32,
        out_mmap_ptr: *mut *mut u8,
        out_mmap_len: *mut usize,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> c_int;

    fn pl_drm_kms_release_frame(
        owned_fds: *const i32,
        num_owned_fds: u32,
        mmap_ptr: *mut u8,
        mmap_len: usize,
    );

    fn pl_drm_kms_destroy(cap: *mut PlDrmKmsCaptureOpaque);
}

/// RAII handle over one grabbed DRM/KMS framebuffer (automatically closes exported DMA-BUF fds
/// and unmaps any dumb-buffer mapping on drop).
pub struct GrabbedKmsFrame {
    pub desc: PlDmaBufDesc,
    owned_fds: [i32; 4],
    num_owned_fds: u32,
    mmap_ptr: *mut u8,
    mmap_len: usize,
}

impl Drop for GrabbedKmsFrame {
    fn drop(&mut self) {
        unsafe {
            pl_drm_kms_release_frame(
                self.owned_fds.as_ptr(),
                self.num_owned_fds,
                self.mmap_ptr,
                self.mmap_len,
            );
        }
    }
}

/// RAII wrapper around `PlDrmKmsCapture` pinned to the dedicated capture/encode media thread.
pub struct DrmKmsCapture {
    raw: *mut PlDrmKmsCaptureOpaque,
    card_path: String,
}

impl DrmKmsCapture {
    pub fn open(card_path: Option<&str>) -> Result<Self, HostError> {
        let c_card = card_path
            .map(CString::new)
            .transpose()
            .map_err(|e| HostError::Capture(format!("invalid DRM card path: {e}")))?;
        let mut err_buf = [0 as c_char; 512];
        let raw = unsafe {
            pl_drm_kms_open(
                c_card.as_ref().map_or(ptr::null(), |s| s.as_ptr()),
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        if raw.is_null() {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(HostError::Capture(msg));
        }
        let card_path = unsafe { CStr::from_ptr(pl_drm_kms_card_path(raw)) }
            .to_string_lossy()
            .into_owned();
        Ok(Self { raw, card_path })
    }

    pub fn card_path(&self) -> &str {
        &self.card_path
    }

    pub fn list_displays(&mut self) -> Vec<DisplayInfo> {
        let mut raw_list = [PlDrmCrtcInfo::default(); 8];
        let n = unsafe { pl_drm_kms_list_crtcs(self.raw, raw_list.as_mut_ptr(), 8) };
        if n <= 0 {
            return Vec::new();
        }
        raw_list[..n as usize]
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let name = unsafe { CStr::from_ptr(c.name.as_ptr()) }
                    .to_string_lossy()
                    .into_owned();
                DisplayInfo {
                    display_id: c.display_id,
                    name,
                    width: c.width,
                    height: c.height,
                    refresh_mhz: c.refresh_mhz,
                    primary: i == 0,
                    hdr_capable: false,
                    virtual_display: false,
                }
            })
            .collect()
    }

    pub fn grab_frame(&mut self, display_index: u32) -> Result<Option<GrabbedKmsFrame>, HostError> {
        let mut desc = PlDmaBufDesc {
            width: 0,
            height: 0,
            drm_fourcc: 0,
            num_planes: 0,
            modifier: 0,
            fds: [-1; 4],
            offsets: [0; 4],
            strides: [0; 4],
            sizes: [0; 4],
            data_type: 0,
            _pad: 0,
            cpu_ptr: ptr::null(),
            cpu_ptrs: [ptr::null(); 4],
        };
        let mut owned_fds = [-1i32; 4];
        let mut num_owned_fds = 0u32;
        let mut mmap_ptr: *mut u8 = ptr::null_mut();
        let mut mmap_len = 0usize;
        let mut err_buf = [0 as c_char; 512];

        let rc = unsafe {
            pl_drm_kms_grab_frame(
                self.raw,
                display_index,
                &mut desc,
                owned_fds.as_mut_ptr(),
                &mut num_owned_fds,
                &mut mmap_ptr,
                &mut mmap_len,
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        if rc < 0 {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(HostError::Capture(msg));
        }
        if rc == 0 {
            return Ok(None);
        }
        let frame = GrabbedKmsFrame {
            desc,
            owned_fds,
            num_owned_fds,
            mmap_ptr,
            mmap_len,
        };
        // Validate AFTER wrapping in `GrabbedKmsFrame` so `Drop` releases DMA-BUF FDs / mmap on error.
        validate_kms_desc(&frame.desc)?;
        Ok(Some(frame))
    }
}

impl Drop for DrmKmsCapture {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { pl_drm_kms_destroy(self.raw) };
            self.raw = ptr::null_mut();
        }
    }
}

/// Validate grabbed DRM/KMS frame metadata before passing into VA-API / swscale.
pub(crate) fn validate_kms_desc(desc: &PlDmaBufDesc) -> Result<(), HostError> {
    if desc.width < 16 || desc.height < 16 || desc.width > 16_384 || desc.height > 16_384 {
        return Err(HostError::Capture(format!(
            "invalid KMS framebuffer dimensions {}x{}",
            desc.width, desc.height
        )));
    }
    if desc.num_planes == 0 || desc.num_planes > 4 {
        return Err(HostError::Capture(format!(
            "invalid KMS plane count {}",
            desc.num_planes
        )));
    }
    if desc.data_type == 0 && desc.fds[0] < 0 {
        return Err(HostError::Capture(
            "KMS DMA-BUF descriptor missing primary fd".into(),
        ));
    }
    if desc.data_type == 2 && desc.cpu_ptr.is_null() {
        return Err(HostError::Capture(
            "KMS dumb-buffer descriptor missing mapped CPU pointer".into(),
        ));
    }
    Ok(())
}

/// Thread-safe `VideoPipelineFactory` for `--system-greeter` SDDM mode.
pub struct DrmKmsPipelineFactory {
    card_path: Option<String>,
    caps: Vec<EncoderCapability>,
    use_nvenc: bool,
    use_sw_fallback: bool,
    tuning: Arc<RwLock<SwEncoderTuning>>,
}

impl DrmKmsPipelineFactory {
    pub fn new(card_path: Option<String>) -> Self {
        let hw_caps = probe_vaapi_capabilities();
        let (caps, use_nvenc, use_sw_fallback) = if !hw_caps.is_empty() {
            (hw_caps, false, false)
        } else {
            let nvenc_caps = probe_nvenc_capabilities();
            if !nvenc_caps.is_empty() {
                (nvenc_caps, true, false)
            } else {
                (probe_sw_capabilities(), false, true)
            }
        };
        Self {
            card_path,
            caps,
            use_nvenc,
            use_sw_fallback,
            tuning: Arc::new(RwLock::new(SwEncoderTuning::default())),
        }
    }
}

impl VideoPipelineFactory for DrmKmsPipelineFactory {
    fn create_pipeline(
        &self,
        mut initial: StreamVideoConfig,
    ) -> Result<Box<dyn VideoPipeline>, HostError> {
        let mut capture = DrmKmsCapture::open(self.card_path.as_deref())?;
        let displays = capture.list_displays();
        if let Some(first) = displays.first()
            && (initial.width == 0 || initial.height == 0)
        {
            initial.width = first.width;
            initial.height = first.height;
        }
        // Keep greeter capture responsive without wasting CPU on login screen
        initial.fps = initial.fps.clamp(15, 60);
        let tuning = *self.tuning.read().unwrap();

        info!(
            card = %capture.card_path(),
            displays = displays.len(),
            width = initial.width,
            height = initial.height,
            fps = initial.fps,
            sw_fallback = self.use_sw_fallback,
            "DRM/KMS SDDM greeter video pipeline initialized"
        );

        Ok(Box::new(DrmKmsPipeline {
            capture,
            displays,
            config: initial,
            tuning,
            use_nvenc: self.use_nvenc,
            use_sw_fallback: self.use_sw_fallback,
            encoder: None,
            frame_counter: 0,
            last_step: Instant::now() - Duration::from_secs(1),
            started_at: Instant::now(),
        }))
    }

    fn probe_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        match DrmKmsCapture::open(self.card_path.as_deref()) {
            Ok(mut cap) => {
                let list = cap.list_displays();
                if list.is_empty() {
                    Ok(vec![DisplayInfo {
                        display_id: 0,
                        name: "DRM-Greeter".into(),
                        width: 1920,
                        height: 1080,
                        refresh_mhz: 60_000,
                        primary: true,
                        hdr_capable: false,
                        virtual_display: false,
                    }])
                } else {
                    Ok(list)
                }
            }
            Err(_) => Ok(vec![DisplayInfo {
                display_id: 0,
                name: "DRM-Greeter".into(),
                width: 1920,
                height: 1080,
                refresh_mhz: 60_000,
                primary: true,
                hdr_capable: false,
                virtual_display: false,
            }]),
        }
    }

    fn probe_encoder_capabilities(&self) -> Vec<EncoderCapability> {
        self.caps.clone()
    }

    fn update_encoder_tuning(&self, tuning: SwEncoderTuning) {
        *self.tuning.write().unwrap() = tuning;
    }
}

struct DrmKmsPipeline {
    capture: DrmKmsCapture,
    displays: Vec<DisplayInfo>,
    config: StreamVideoConfig,
    tuning: SwEncoderTuning,
    use_nvenc: bool,
    use_sw_fallback: bool,
    encoder: Option<Box<dyn LinuxGpuEncoder>>,
    frame_counter: u32,
    last_step: Instant,
    started_at: Instant,
}

impl DrmKmsPipeline {
    fn ensure_encoder(
        &mut self,
        desc: &PlDmaBufDesc,
    ) -> Result<&mut dyn LinuxGpuEncoder, HostError> {
        if self.encoder.is_none() {
            // If KMS fell back to MAP_DUMB CPU pointer (`data_type == 2`), use software encoder directly
            // since VA-API requires a DMA-BUF fd.
            let enc: Box<dyn LinuxGpuEncoder> = if desc.data_type != 0 || self.use_sw_fallback {
                let mut sw_cfg = self.config.clone();
                if sw_cfg.codec == VideoCodec::Av1 {
                    sw_cfg.codec = VideoCodec::H264;
                }
                Box::new(SwFallbackEncoder::new_tuned(&sw_cfg, &self.tuning)?)
            } else if self.use_nvenc {
                Box::new(NvencEncoder::new(&self.config)?)
            } else {
                let node = find_render_node_for_dmabuf(desc, self.config.codec);
                match VaapiDmaBufEncoder::new(&self.config, node.as_deref()) {
                    Ok(va) => Box::new(va),
                    Err(e) => {
                        warn!(error = %e, "VA-API encoder init failed for KMS DMA-BUF; falling back to SW encoder");
                        let mut sw_cfg = self.config.clone();
                        if sw_cfg.codec == VideoCodec::Av1 {
                            sw_cfg.codec = VideoCodec::H264;
                        }
                        Box::new(SwFallbackEncoder::new_tuned(&sw_cfg, &self.tuning)?)
                    }
                }
            };
            self.encoder = Some(enc);
        }
        Ok(self.encoder.as_deref_mut().expect("encoder initialized"))
    }
}

impl VideoPipeline for DrmKmsPipeline {
    fn backend_name(&self) -> &'static str {
        "linux-drm-kms-greeter"
    }

    fn list_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        Ok(self.displays.clone())
    }

    fn reconfigure(&mut self, mut config: StreamVideoConfig) -> Result<(), HostError> {
        config.fps = config.fps.clamp(15, 60);
        self.config = config;
        self.encoder = None;
        Ok(())
    }

    fn step(&mut self, timeout: Duration, force_idr: bool) -> Result<PipelineStep, HostError> {
        let interval = Duration::from_secs_f64(1.0 / f64::from(self.config.fps.max(15)));
        let elapsed = self.last_step.elapsed();
        if elapsed < interval {
            let wait = (interval - elapsed).min(timeout);
            if !wait.is_zero() {
                std::thread::sleep(wait);
            }
            if self.last_step.elapsed() < interval {
                return Ok(PipelineStep::Idle);
            }
        }
        self.last_step = Instant::now();

        let cap_t0 = Instant::now();
        let Some(frame) = self.capture.grab_frame(self.config.display_id)? else {
            return Ok(PipelineStep::Idle);
        };
        let capture_us = cap_t0.elapsed().as_micros() as u32;

        // If the framebuffer dimensions changed (e.g. display mode switch), recreate encoder smoothly.
        if (frame.desc.width != self.config.width || frame.desc.height != self.config.height)
            && self.config.width > 0
            && self.config.height > 0
        {
            self.config.width = frame.desc.width & !1;
            self.config.height = frame.desc.height & !1;
            self.encoder = None;
        }

        let next_id = self.frame_counter.wrapping_add(1).max(1);
        self.frame_counter = next_id;
        let ts_us = self.started_at.elapsed().as_micros() as u64;
        let need_idr = force_idr || next_id == 1;

        let desc = frame.desc;
        let enc = self.ensure_encoder(&desc)?;
        match enc.encode_dmabuf(&desc, next_id, ts_us, need_idr)? {
            Some(mut pkt) => {
                pkt.capture_duration_us = capture_us;
                Ok(PipelineStep::Encoded(pkt))
            }
            None => Ok(PipelineStep::Idle),
        }
    }

    fn update_bitrate(&mut self, bitrate_kbps: u32) -> Result<(), HostError> {
        self.config.target_bitrate_kbps = bitrate_kbps;
        if let Some(enc) = &mut self.encoder {
            enc.update_bitrate(bitrate_kbps)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_kms_desc_rejects_invalid_and_accepts_valid_descriptors() {
        let mut desc = PlDmaBufDesc {
            width: 1920,
            height: 1080,
            drm_fourcc: 0x3432_5258, // XR24
            num_planes: 1,
            modifier: 0,
            fds: [7, -1, -1, -1],
            offsets: [0; 4],
            strides: [1920 * 4, 0, 0, 0],
            sizes: [1920 * 1080 * 4, 0, 0, 0],
            data_type: 0,
            _pad: 0,
            cpu_ptr: ptr::null(),
            cpu_ptrs: [ptr::null(); 4],
        };
        assert!(validate_kms_desc(&desc).is_ok());

        desc.width = 0;
        assert!(validate_kms_desc(&desc).is_err());

        desc.width = 1920;
        desc.fds[0] = -1;
        assert!(validate_kms_desc(&desc).is_err());

        // Dumb-buffer CPU pointer descriptor
        let dummy = [0u8; 4];
        desc.data_type = 2;
        desc.cpu_ptr = dummy.as_ptr();
        assert!(validate_kms_desc(&desc).is_ok());

        desc.cpu_ptr = ptr::null();
        assert!(validate_kms_desc(&desc).is_err());
    }

    #[test]
    fn opening_nonexistent_drm_card_returns_clean_capture_error() {
        let res = DrmKmsCapture::open(Some("/dev/dri/card_nonexistent_prismlink_test"));
        assert!(res.is_err());
    }
}
