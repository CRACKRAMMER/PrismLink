use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use prismlink_host_core::{HostError, PipelineStep, VideoPipeline, VideoPipelineFactory};
use prismlink_media_common::{
    ChromaSubsampling, DisplayInfo, EncoderCapability, ForcedEncoder, StreamVideoConfig,
    SwEncoderTuning, VideoCodec,
};
use tracing::{info, warn};

use crate::encoder::{
    LinuxGpuEncoder, NvencEncoder, SwFallbackEncoder, VaapiDmaBufEncoder,
    find_render_node_for_dmabuf, has_hw_yuv444, probe_nvenc_capabilities, probe_sw_capabilities,
    probe_vaapi_capabilities,
};
use crate::pw_capture::PipeWireDmaBufCapture;
use crate::session::DisplayNodeOpener;

/// Software 4:4:4 ("Sharp Text") frame rate ceiling to prevent static office CPU saturation.
const SW_444_MAX_FPS: u32 = 60;

/// Factory creating a live PipeWire DMA-BUF -> matched `/dev/dri/renderD*` VA-API zero-copy
/// `VideoPipeline` right on `host-core`'s dedicated OS media thread (with runtime FFmpeg NVENC
/// hardware support on NVIDIA hosts, or automatic low-latency software fallback on no-GPU VMs).
pub struct LinuxLivePipelineFactory {
    pipewire_fd: Option<Arc<OwnedFd>>,
    pipewire_node_id: u32,
    display_width: u32,
    display_height: u32,
    displays: Vec<DisplayInfo>,
    display_node_opener: Option<DisplayNodeOpener>,
    caps: Vec<EncoderCapability>,
    use_nvenc: bool,
    use_sw_fallback: bool,
    tuning: Arc<RwLock<SwEncoderTuning>>,
    selected_display_id: Arc<AtomicU32>,
}

impl LinuxLivePipelineFactory {
    pub fn new(
        pipewire_fd: Option<OwnedFd>,
        pipewire_node_id: u32,
        display_width: u32,
        display_height: u32,
    ) -> Self {
        let hw_caps = probe_vaapi_capabilities();
        let (caps, use_nvenc, use_sw_fallback) = if !hw_caps.is_empty() {
            (hw_caps, false, false)
        } else {
            let nvenc_caps = probe_nvenc_capabilities();
            if !nvenc_caps.is_empty() {
                info!(
                    codecs = nvenc_caps.len(),
                    "VA-API unavailable; activated runtime NVIDIA NVENC ULL hardware encoder"
                );
                (nvenc_caps, true, false)
            } else {
                warn!(
                    "No hardware VA-API or NVENC encoder found; falling back to VM low-latency software encoder (libx264 default, libx265 optional)"
                );
                (probe_sw_capabilities(), false, true)
            }
        };
        let default_display = vec![DisplayInfo {
            display_id: 0,
            name: "Wayland-Primary".into(),
            width: display_width,
            height: display_height,
            refresh_mhz: 120_000,
            primary: true,
            hdr_capable: false,
            virtual_display: false,
        }];
        Self {
            pipewire_fd: pipewire_fd.map(Arc::new),
            pipewire_node_id,
            display_width,
            display_height,
            displays: default_display,
            display_node_opener: None,
            caps,
            use_nvenc,
            use_sw_fallback,
            tuning: Arc::new(RwLock::new(SwEncoderTuning::default())),
            selected_display_id: Arc::new(AtomicU32::new(0)),
        }
    }

    pub fn with_displays(
        mut self,
        displays: Vec<DisplayInfo>,
        display_node_opener: Option<DisplayNodeOpener>,
    ) -> Self {
        if !displays.is_empty() {
            self.displays = displays;
        }
        self.display_node_opener = display_node_opener;
        self
    }
}

fn resolve_linux_pipeline_modes(
    base_use_nvenc: bool,
    base_use_sw_fallback: bool,
    config: &mut StreamVideoConfig,
    tuning_snap: SwEncoderTuning,
) -> (bool, bool) {
    let force_sw = matches!(
        tuning_snap.forced_encoder,
        ForcedEncoder::SwX264 | ForcedEncoder::SwX265
    );
    if tuning_snap.forced_encoder == ForcedEncoder::SwX264 {
        config.codec = VideoCodec::H264;
    } else if tuning_snap.forced_encoder == ForcedEncoder::SwX265 {
        config.codec = VideoCodec::Hevc;
    }
    let want_sw_444 = config.chroma == ChromaSubsampling::Yuv444
        && !base_use_nvenc
        && !has_hw_yuv444(config.codec);
    let force_nvenc = tuning_snap.forced_encoder == ForcedEncoder::Nvenc
        && !probe_nvenc_capabilities().is_empty();
    let force_vaapi = tuning_snap.forced_encoder == ForcedEncoder::Vaapi
        && !probe_vaapi_capabilities().is_empty();
    let sw_mode =
        force_sw || (!force_nvenc && !force_vaapi && (base_use_sw_fallback || want_sw_444));
    let nvenc_mode = !sw_mode && (force_nvenc || (!force_vaapi && base_use_nvenc));
    if sw_mode && config.chroma == ChromaSubsampling::Yuv444 {
        // Power guardrail for SW 4:4:4 ("Sharp Text"): enforce static-frame downclock & <= 60fps cap
        config.static_frame_downclock = true;
        config.constant_fps = false;
        config.fps = config.fps.min(SW_444_MAX_FPS);
    }
    (sw_mode, nvenc_mode)
}

impl VideoPipelineFactory for LinuxLivePipelineFactory {
    fn create_pipeline(
        &self,
        initial: StreamVideoConfig,
    ) -> Result<Box<dyn VideoPipeline>, HostError> {
        self.create_pipeline_for_display(initial.display_id, initial)
    }

    fn create_pipeline_for_display(
        &self,
        display_id: u32,
        mut initial: StreamVideoConfig,
    ) -> Result<Box<dyn VideoPipeline>, HostError> {
        let tuning_snap = *self.tuning.read().unwrap();
        let (sw_mode, nvenc_mode) = resolve_linux_pipeline_modes(
            self.use_nvenc,
            self.use_sw_fallback,
            &mut initial,
            tuning_snap,
        );

        // Open on-demand PipeWire stream for secondary display_id > 0 when compositor opener is available.
        let (extra_pw_fd, target_node_id, extra_guard): (
            Option<OwnedFd>,
            u32,
            Option<Box<dyn Send>>,
        ) = if display_id > 0
            && let Some(opener) = &self.display_node_opener
        {
            match opener(display_id) {
                Ok((fd_opt, nid, guard)) => (fd_opt, nid, Some(guard)),
                Err(e) => {
                    warn!(
                        display_id,
                        error = %e,
                        "Failed to open secondary display PipeWire stream; falling back to primary node"
                    );
                    (None, self.pipewire_node_id, None)
                }
            }
        } else {
            (None, self.pipewire_node_id, None)
        };

        let raw_fd = extra_pw_fd
            .as_ref()
            .map(AsRawFd::as_raw_fd)
            .or_else(|| self.pipewire_fd.as_ref().map(|f| f.as_raw_fd()));
        let capture_shm_fallback = sw_mode || nvenc_mode;
        // NVENC FFmpeg shim maps SHM/CPU frames via libswscale -> NV12, so negotiate SHM capture when nvenc_mode.
        let capture = PipeWireDmaBufCapture::connect(raw_fd, target_node_id, capture_shm_fallback)?;
        let (disp_w, disp_h) = self
            .displays
            .iter()
            .find(|d| d.display_id == display_id)
            .map(|d| (d.width, d.height))
            .unwrap_or((self.display_width, self.display_height));
        Ok(Box::new(LinuxZeroCopyVideoPipeline {
            capture,
            encoder: None,
            config: initial,
            frame_id: 0,
            epoch: Instant::now(),
            display_width: disp_w,
            display_height: disp_h,
            displays: self.displays.clone(),
            primary_pipewire_fd: self.pipewire_fd.clone(),
            primary_node_id: self.pipewire_node_id,
            target_node_id,
            display_node_opener: self.display_node_opener.clone(),
            base_use_nvenc: self.use_nvenc,
            base_use_sw_fallback: self.use_sw_fallback,
            capture_shm_fallback,
            use_nvenc: nvenc_mode,
            use_sw_fallback: sw_mode,
            tuning: self.tuning.clone(),
            next_frame_slot: None,
            last_encoded_at: None,
            last_was_repeat: false,
            last_frame_hash: None,
            _extra_pw_fd: extra_pw_fd,
            _extra_stream_guard: extra_guard,
        }))
    }

    fn probe_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        Ok(self.displays.clone())
    }

    fn probe_encoder_capabilities(&self) -> Vec<EncoderCapability> {
        self.caps.clone()
    }

    fn update_encoder_tuning(&self, tuning: SwEncoderTuning) {
        *self.tuning.write().unwrap() = tuning;
    }

    fn select_display(&self, display_id: u32) -> Result<(), HostError> {
        self.selected_display_id
            .store(display_id, Ordering::Relaxed);
        Ok(())
    }
}

struct LinuxZeroCopyVideoPipeline {
    capture: PipeWireDmaBufCapture,
    encoder: Option<Box<dyn LinuxGpuEncoder>>,
    config: StreamVideoConfig,
    frame_id: u32,
    epoch: Instant,
    display_width: u32,
    display_height: u32,
    displays: Vec<DisplayInfo>,
    primary_pipewire_fd: Option<Arc<OwnedFd>>,
    primary_node_id: u32,
    target_node_id: u32,
    display_node_opener: Option<DisplayNodeOpener>,
    base_use_nvenc: bool,
    base_use_sw_fallback: bool,
    capture_shm_fallback: bool,
    use_nvenc: bool,
    use_sw_fallback: bool,
    tuning: Arc<RwLock<SwEncoderTuning>>,
    /// Deadline-based token-bucket pacer anchored to frame arrival (prevents 75Hz->25fps beat-frequency drops!).
    next_frame_slot: Option<Instant>,
    last_encoded_at: Option<Instant>,
    /// True when the most recently encoded frame was a synthetic CFR idle repeat (so the next real
    /// compositor frame is NEVER dropped due to phase-locking against synthetic repeat deadlines).
    last_was_repeat: bool,
    last_frame_hash: Option<u64>,
    _extra_pw_fd: Option<OwnedFd>,
    _extra_stream_guard: Option<Box<dyn Send>>,
}

impl VideoPipeline for LinuxZeroCopyVideoPipeline {
    fn backend_name(&self) -> &'static str {
        if self.use_nvenc {
            "linux-pipewire-nvenc-ull"
        } else if self.use_sw_fallback && self.config.chroma == ChromaSubsampling::Yuv444 {
            "linux-pipewire-sw-444-sharp-text"
        } else if self.use_sw_fallback {
            "linux-pipewire-shm-sw-vm-fallback"
        } else {
            "linux-pipewire-dmabuf-vaapi-zero-copy"
        }
    }

    fn list_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        if !self.displays.is_empty() {
            return Ok(self.displays.clone());
        }
        Ok(vec![DisplayInfo {
            display_id: 0,
            name: "Wayland-Primary".into(),
            width: self.display_width,
            height: self.display_height,
            refresh_mhz: 120_000,
            primary: true,
            hdr_capable: false,
            virtual_display: false,
        }])
    }

    fn reconfigure(&mut self, mut config: StreamVideoConfig) -> Result<(), HostError> {
        let tuning_snap = *self.tuning.read().unwrap();
        let (sw_mode, nvenc_mode) = resolve_linux_pipeline_modes(
            self.base_use_nvenc,
            self.base_use_sw_fallback,
            &mut config,
            tuning_snap,
        );
        let want_shm_fallback = sw_mode || nvenc_mode;
        let display_changed = config.display_id != self.config.display_id;
        if display_changed {
            if config.display_id == 0 {
                self._extra_pw_fd = None;
                self._extra_stream_guard = None;
                self.target_node_id = self.primary_node_id;
            } else if let Some(opener) = &self.display_node_opener {
                match opener(config.display_id) {
                    Ok((fd_opt, nid, guard)) => {
                        self._extra_pw_fd = fd_opt;
                        self._extra_stream_guard = Some(guard);
                        self.target_node_id = nid;
                    }
                    Err(e) => {
                        warn!(
                            display_id = config.display_id,
                            error = %e,
                            "reconfigure failed to open secondary display PipeWire node; keeping primary"
                        );
                        self._extra_pw_fd = None;
                        self._extra_stream_guard = None;
                        self.target_node_id = self.primary_node_id;
                    }
                }
            }
            if let Some(d) = self
                .displays
                .iter()
                .find(|d| d.display_id == config.display_id)
            {
                self.display_width = d.width;
                self.display_height = d.height;
            }
        }
        if display_changed || want_shm_fallback != self.capture_shm_fallback {
            let raw_fd = self
                ._extra_pw_fd
                .as_ref()
                .map(AsRawFd::as_raw_fd)
                .or_else(|| self.primary_pipewire_fd.as_ref().map(|f| f.as_raw_fd()));
            self.capture =
                PipeWireDmaBufCapture::connect(raw_fd, self.target_node_id, want_shm_fallback)?;
            self.capture_shm_fallback = want_shm_fallback;
        }
        self.use_sw_fallback = sw_mode;
        self.use_nvenc = nvenc_mode;
        self.config = config;
        self.next_frame_slot = None;
        self.last_was_repeat = false;
        // Recreate GPU/SW encoder cleanly on next frame so render node & target FPS/res/chroma match
        self.encoder = None;
        Ok(())
    }

    fn step(&mut self, timeout: Duration, force_idr: bool) -> Result<PipelineStep, HostError> {
        let t_cap = Instant::now();
        let target_fps = if self.use_sw_fallback {
            self.config.fps.clamp(15, SW_444_MAX_FPS)
        } else {
            self.config.fps.clamp(15, 360)
        };
        let frame_interval = Duration::from_secs_f64(1.0 / target_fps as f64);
        let poll_timeout = if self.config.constant_fps && self.frame_id > 0 {
            if let Some(slot) = self.next_frame_slot {
                slot.saturating_duration_since(Instant::now()).min(timeout)
            } else {
                timeout.min(frame_interval)
            }
        } else {
            timeout
        };
        let Some(borrowed) = self.capture.poll_frame(poll_timeout)? else {
            // Constant Frame Rate (CFR) pacing: when PipeWire delivers no new damage frame within
            // the target frame interval, re-encode the GPU-resident last frame at steady cadence.
            if self.config.constant_fps
                && self.frame_id > 0
                && let Some(enc) = self.encoder.as_mut()
            {
                let mut now = Instant::now();
                let idr_due = force_idr
                    && self
                        .last_encoded_at
                        .is_none_or(|t| now.saturating_duration_since(t) >= frame_interval);
                // Avoid sub-millisecond `pw_loop_iterate(0)` busy spin right before the slot due time.
                if !idr_due
                    && let Some(slot) = self.next_frame_slot
                    && now < slot
                {
                    let rem = slot.saturating_duration_since(now);
                    if rem <= Duration::from_millis(1) {
                        std::thread::sleep(rem);
                        now = Instant::now();
                    }
                }
                let due = self.next_frame_slot.is_none_or(|slot| now >= slot);
                if due || idr_due {
                    self.frame_id = self.frame_id.wrapping_add(1).max(1);
                    let ts_us = self.epoch.elapsed().as_micros() as u64;
                    let pkt_opt = enc.repeat_last_frame(self.frame_id, ts_us, force_idr)?;
                    self.last_encoded_at = Some(now);
                    self.last_was_repeat = true;
                    self.next_frame_slot = Some(match self.next_frame_slot {
                        Some(prev) if prev + frame_interval > now => prev + frame_interval,
                        _ => now + frame_interval,
                    });
                    if let Some(pkt) = pkt_opt {
                        return Ok(PipelineStep::Encoded(pkt));
                    }
                }
            }
            return Ok(PipelineStep::Idle);
        };
        let capture_us = t_cap.elapsed().as_micros().min(50_000) as u32;
        let frame_arrived_at = Instant::now();
        let desc = *borrowed.desc();

        // Deadline-based token-bucket FPS limiter anchored to frame ARRIVAL (never post-encode completion!):
        // Prevents beat-frequency aliasing (e.g., 75Hz compositor -> 60fps target drops only 1-in-5 frames
        // cleanly to deliver 60.0 FPS instead of aliasing down to 25 FPS!).
        // CRITICAL CFR RULE: When the previous emitted frame was a synthetic CFR repeat (`last_was_repeat`),
        // NEVER drop a fresh real PipeWire frame — doing so phase-locks a 60Hz compositor against 120Hz CFR
        // repeats and freezes the screen on Frame #1 forever!
        let next_slot_opt = evaluate_real_frame_pacing(
            frame_arrived_at,
            frame_interval,
            self.next_frame_slot,
            self.frame_id > 0,
            force_idr,
            self.last_was_repeat,
        );
        let Some(next_slot) = next_slot_opt else {
            drop(borrowed);
            return Ok(PipelineStep::Idle);
        };

        if !force_idr && self.frame_id > 0 {
            let tuning_snap = *self.tuning.read().unwrap();
            let allow_static_downclock = !self.config.constant_fps
                && (self.config.static_frame_downclock
                    || (self.use_sw_fallback && tuning_snap.static_frame_downclock));
            if self.use_sw_fallback
                && allow_static_downclock
                && !desc.cpu_ptr.is_null()
                && let Some(h) = sample_rgb32_frame_hash(&desc)
            {
                let is_static = self.last_frame_hash == Some(h);
                if is_static
                    && self.last_encoded_at.is_some_and(|t| {
                        frame_arrived_at.saturating_duration_since(t) < Duration::from_millis(500)
                    })
                {
                    drop(borrowed);
                    return Ok(PipelineStep::Idle);
                }
                self.last_frame_hash = Some(h);
            }
        }
        self.next_frame_slot = Some(next_slot);

        // Lazy initialize encoder on the first real frame so we match the exact `/dev/dri/renderD*`
        // node that allocated PipeWire/KWin's buffer (multi-GPU safe!).
        if self.encoder.is_none() {
            if self.use_nvenc {
                info!(
                    src_w = desc.width,
                    src_h = desc.height,
                    enc_w = self.config.width,
                    enc_h = self.config.height,
                    fps = self.config.fps,
                    codec = ?self.config.codec,
                    "Initializing runtime NVIDIA NVENC ULL hardware encoder"
                );
                let enc = NvencEncoder::new(&self.config)?;
                self.encoder = Some(Box::new(enc));
            } else if self.use_sw_fallback {
                let tuning = *self.tuning.read().unwrap();
                info!(
                    src_w = desc.width,
                    src_h = desc.height,
                    fourcc = format_args!("0x{:08x}", desc.drm_fourcc),
                    data_type = desc.data_type,
                    mapped_ptr = !desc.cpu_ptr.is_null(),
                    enc_w = self.config.width,
                    enc_h = self.config.height,
                    fps = self.config.fps,
                    codec = ?self.config.codec,
                    preset = ?tuning.preset,
                    rate_control = ?tuning.rate_control,
                    threads = tuning.threads,
                    "Initializing VM software low-latency fallback encoder"
                );
                let enc = SwFallbackEncoder::new_tuned(&self.config, &tuning)?;
                self.encoder = Some(Box::new(enc));
            } else {
                let matched_node = find_render_node_for_dmabuf(&desc, self.config.codec);
                info!(
                    render_node = ?matched_node,
                    src_w = desc.width,
                    src_h = desc.height,
                    fourcc = format_args!("0x{:08x}", desc.drm_fourcc),
                    modifier = format_args!("0x{:016x}", desc.modifier),
                    num_planes = desc.num_planes,
                    strides = ?&desc.strides[..desc.num_planes.min(4) as usize],
                    offsets = ?&desc.offsets[..desc.num_planes.min(4) as usize],
                    sizes = ?&desc.sizes[..desc.num_planes.min(4) as usize],
                    enc_w = self.config.width,
                    enc_h = self.config.height,
                    fps = self.config.fps,
                    codec = ?self.config.codec,
                    "Matched DMA-BUF GPU render node; initializing zero-copy VA-API encoder"
                );
                let enc = VaapiDmaBufEncoder::new(&self.config, matched_node.as_deref())?;
                self.encoder = Some(Box::new(enc));
            }
        }

        self.frame_id = self.frame_id.wrapping_add(1).max(1);
        let ts_us = self.epoch.elapsed().as_micros() as u64;
        let enc = self.encoder.as_mut().unwrap();
        let pkt_opt =
            enc.encode_dmabuf(&desc, self.frame_id, ts_us, force_idr || self.frame_id == 1)?;
        self.last_encoded_at = Some(Instant::now());
        self.last_was_repeat = false;
        // `borrowed` drops right here -> calls `pl_pw_cap_release_frame` returning buffer to PipeWire!
        drop(borrowed);

        match pkt_opt {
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

/// Real GPU VA-API hardware-encoded test pattern pipeline (`--test-pattern` mode on Linux),
/// with automatic low-latency software fallback on VMs without a VA-API render node.
pub struct VaapiTestPatternFactory {
    caps: Vec<EncoderCapability>,
    use_sw_fallback: bool,
    tuning: Arc<RwLock<SwEncoderTuning>>,
    selected_display_id: Arc<AtomicU32>,
}

impl Default for VaapiTestPatternFactory {
    fn default() -> Self {
        Self::new()
    }
}

impl VaapiTestPatternFactory {
    pub fn new() -> Self {
        let hw_caps = probe_vaapi_capabilities();
        let (caps, use_sw_fallback) = if hw_caps.is_empty() {
            (probe_sw_capabilities(), true)
        } else {
            (hw_caps, false)
        };
        Self {
            caps,
            use_sw_fallback,
            tuning: Arc::new(RwLock::new(SwEncoderTuning::default())),
            selected_display_id: Arc::new(AtomicU32::new(0)),
        }
    }

    fn has_hw_444(&self, codec: prismlink_media_common::VideoCodec) -> bool {
        self.caps
            .iter()
            .any(|c| c.codec == codec && c.supports_yuv444)
    }
}

enum TestPatternEncoder {
    Vaapi(VaapiDmaBufEncoder),
    Sw(SwFallbackEncoder),
}

impl TestPatternEncoder {
    fn encode_test_frame(
        &mut self,
        frame_id: u32,
        ts_us: u64,
        is_idr: bool,
    ) -> Result<Option<prismlink_media_common::EncodedPacket>, HostError> {
        match self {
            Self::Vaapi(e) => e.encode_test_frame(frame_id, ts_us, is_idr),
            Self::Sw(e) => e.encode_test_frame(frame_id, ts_us, is_idr),
        }
    }

    fn update_bitrate(&mut self, bitrate_kbps: u32) -> Result<(), HostError> {
        match self {
            Self::Vaapi(e) => e.update_bitrate(bitrate_kbps),
            Self::Sw(e) => e.update_bitrate(bitrate_kbps),
        }
    }
}

impl VideoPipelineFactory for VaapiTestPatternFactory {
    fn create_pipeline(
        &self,
        mut initial: StreamVideoConfig,
    ) -> Result<Box<dyn VideoPipeline>, HostError> {
        let tuning = *self.tuning.read().unwrap();
        let force_sw = matches!(
            tuning.forced_encoder,
            ForcedEncoder::SwX264 | ForcedEncoder::SwX265
        );
        if tuning.forced_encoder == ForcedEncoder::SwX264 {
            initial.codec = VideoCodec::H264;
        } else if tuning.forced_encoder == ForcedEncoder::SwX265 {
            initial.codec = VideoCodec::Hevc;
        } else if self.use_sw_fallback && initial.codec == VideoCodec::Av1 {
            initial.codec = VideoCodec::H264;
        }
        let wants_sw_444 =
            initial.chroma == ChromaSubsampling::Yuv444 && !self.has_hw_444(initial.codec);
        if wants_sw_444 {
            initial.fps = initial.fps.clamp(1, SW_444_MAX_FPS);
            initial.static_frame_downclock = true;
        }

        let encoder = if self.use_sw_fallback || wants_sw_444 || force_sw {
            let sw = SwFallbackEncoder::new_tuned(&initial, &tuning)?;
            info!(
                backend = sw.render_node(),
                width = initial.width,
                height = initial.height,
                fps = initial.fps,
                codec = ?initial.codec,
                chroma = ?initial.chroma,
                "Initialized SW test-pattern pipeline (VM fallback or SW 4:4:4 Sharp Text)"
            );
            TestPatternEncoder::Sw(sw)
        } else {
            let va = VaapiDmaBufEncoder::new(&initial, None)?;
            info!(
                render_node = va.render_node(),
                width = initial.width,
                height = initial.height,
                fps = initial.fps,
                codec = ?initial.codec,
                color_space = ?initial.color_space,
                "Initialized real VA-API hardware test-pattern pipeline"
            );
            TestPatternEncoder::Vaapi(va)
        };
        Ok(Box::new(VaapiTestPatternPipeline {
            encoder,
            config: initial,
            caps: self.caps.clone(),
            use_sw_fallback: self.use_sw_fallback,
            tuning: self.tuning.clone(),
            frame_id: 0,
            epoch: Instant::now(),
            next_tick: Instant::now(),
        }))
    }

    fn probe_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        let active_id = self.selected_display_id.load(Ordering::Relaxed);
        Ok(vec![DisplayInfo {
            display_id: 0,
            name: "VAAPI-TestPattern-1440p120".into(),
            width: 2560,
            height: 1440,
            refresh_mhz: 120_000,
            primary: active_id == 0,
            hdr_capable: true,
            virtual_display: true,
        }])
    }

    fn probe_encoder_capabilities(&self) -> Vec<EncoderCapability> {
        self.caps.clone()
    }

    fn update_encoder_tuning(&self, tuning: SwEncoderTuning) {
        *self.tuning.write().unwrap() = tuning;
    }

    fn select_display(&self, display_id: u32) -> Result<(), HostError> {
        self.selected_display_id
            .store(display_id, Ordering::Relaxed);
        Ok(())
    }
}

struct VaapiTestPatternPipeline {
    encoder: TestPatternEncoder,
    config: StreamVideoConfig,
    caps: Vec<EncoderCapability>,
    use_sw_fallback: bool,
    tuning: Arc<RwLock<SwEncoderTuning>>,
    frame_id: u32,
    epoch: Instant,
    next_tick: Instant,
}

impl VideoPipeline for VaapiTestPatternPipeline {
    fn backend_name(&self) -> &'static str {
        match self.encoder {
            TestPatternEncoder::Vaapi(_) => "linux-vaapi-hardware-test-pattern",
            TestPatternEncoder::Sw(_) => "linux-sw-test-pattern",
        }
    }

    fn list_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        Ok(vec![DisplayInfo {
            display_id: 0,
            name: "VAAPI-TestPattern".into(),
            width: self.config.width,
            height: self.config.height,
            refresh_mhz: self.config.fps * 1000,
            primary: true,
            hdr_capable: true,
            virtual_display: true,
        }])
    }

    fn reconfigure(&mut self, mut config: StreamVideoConfig) -> Result<(), HostError> {
        let tuning = *self.tuning.read().unwrap();
        let force_sw = matches!(
            tuning.forced_encoder,
            ForcedEncoder::SwX264 | ForcedEncoder::SwX265
        );
        if tuning.forced_encoder == ForcedEncoder::SwX264 {
            config.codec = VideoCodec::H264;
        } else if tuning.forced_encoder == ForcedEncoder::SwX265 {
            config.codec = VideoCodec::Hevc;
        }
        let has_hw_444 = self
            .caps
            .iter()
            .any(|c| c.codec == config.codec && c.supports_yuv444);
        let wants_sw_444 = config.chroma == ChromaSubsampling::Yuv444 && !has_hw_444;
        if wants_sw_444 {
            config.fps = config.fps.clamp(1, SW_444_MAX_FPS);
            config.static_frame_downclock = true;
        }
        let new_enc = if self.use_sw_fallback || wants_sw_444 || force_sw {
            SwFallbackEncoder::new_tuned(&config, &tuning).map(TestPatternEncoder::Sw)
        } else {
            let prev_node = match &self.encoder {
                TestPatternEncoder::Vaapi(va) => Some(va.render_node().to_owned()),
                TestPatternEncoder::Sw(_) => None,
            };
            VaapiDmaBufEncoder::new(&config, prev_node.as_deref()).map(TestPatternEncoder::Vaapi)
        };
        match new_enc {
            Ok(enc) => {
                self.encoder = enc;
                self.config = config;
                Ok(())
            }
            Err(e) => {
                warn!(error = %e, "reconfigure test encoder failed");
                Err(e)
            }
        }
    }

    fn step(&mut self, timeout: Duration, force_idr: bool) -> Result<PipelineStep, HostError> {
        let interval = Duration::from_secs_f64(1.0 / self.config.fps.max(1) as f64);
        let now = Instant::now();
        if self.next_tick > now {
            let wait = (self.next_tick - now).min(timeout);
            std::thread::sleep(wait);
            if Instant::now() < self.next_tick {
                return Ok(PipelineStep::Idle);
            }
        }
        self.next_tick = Instant::now() + interval;

        self.frame_id = self.frame_id.wrapping_add(1).max(1);
        let ts_us = self.epoch.elapsed().as_micros() as u64;
        let is_idr = force_idr || self.frame_id == 1 || self.frame_id.is_multiple_of(300);
        match self
            .encoder
            .encode_test_frame(self.frame_id, ts_us, is_idr)?
        {
            Some(pkt) => Ok(PipelineStep::Encoded(pkt)),
            None => Ok(PipelineStep::Idle),
        }
    }

    fn update_bitrate(&mut self, bitrate_kbps: u32) -> Result<(), HostError> {
        self.config.target_bitrate_kbps = bitrate_kbps;
        self.encoder.update_bitrate(bitrate_kbps)
    }
}

/// Ultra-fast 16x16-stride FNV-1a frame hash for SW 4:4:4 static-frame downclocking (< 0.08ms CPU).
fn sample_rgb32_frame_hash(desc: &crate::encoder::PlDmaBufDesc) -> Option<u64> {
    if desc.cpu_ptr.is_null() || desc.width == 0 || desc.height == 0 {
        return None;
    }
    let w = desc.width as usize;
    let h = desc.height as usize;
    let row_bytes = w.checked_mul(4)?;
    let stride = desc.strides[0] as usize;
    let offset = desc.offsets[0] as usize;
    if stride < row_bytes {
        return None;
    }
    let total_needed = stride.checked_mul(h)?.checked_add(offset)?;
    if desc.sizes[0] > 0 && total_needed > desc.sizes[0] as usize {
        return None;
    }
    let base = unsafe { desc.cpu_ptr.add(offset) };
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut y = 0usize;
    while y < h {
        let row = unsafe { std::slice::from_raw_parts(base.add(y * stride), row_bytes) };
        let mut x = 0usize;
        while x < w {
            let o = x * 4;
            let px = u32::from_ne_bytes([row[o], row[o + 1], row[o + 2], row[o + 3]]);
            hash ^= u64::from(px);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            x += 16;
        }
        y += 16;
    }
    Some(hash)
}

/// Evaluate whether a newly arrived real PipeWire frame should be encoded now and compute the next
/// deadline slot.
///
/// - On Frame #1 (`!has_prior_frame`) or `force_idr`, always accept and schedule the next slot one
///   full `frame_interval` in the future (never in the past).
/// - When the previously emitted frame was a synthetic CFR repeat (`last_was_repeat`), ALWAYS accept
///   the fresh real frame immediately and re-anchor `next_slot = frame_arrived_at + frame_interval`
///   so a 60Hz compositor feeding a 120Hz CFR pipeline can never phase-lock into dropping every real
///   frame.
/// - Otherwise (back-to-back real frames), drop excess frames arriving more than 2ms ahead of `slot`
///   so higher-refresh compositors cleanly pace down to `target_fps`.
fn evaluate_real_frame_pacing(
    frame_arrived_at: Instant,
    frame_interval: Duration,
    next_frame_slot: Option<Instant>,
    has_prior_frame: bool,
    force_idr: bool,
    last_was_repeat: bool,
) -> Option<Instant> {
    if !has_prior_frame || force_idr {
        return Some(frame_arrived_at + frame_interval);
    }
    if last_was_repeat {
        return Some(frame_arrived_at + frame_interval);
    }
    let slack = Duration::from_millis(2);
    if let Some(slot) = next_frame_slot
        && frame_arrived_at + slack < slot
    {
        return None;
    }
    let next_slot = match next_frame_slot {
        Some(prev) => {
            let advanced = prev + frame_interval;
            // Never lag behind current arrival by more than 1 interval after idle pauses
            if advanced + frame_interval < frame_arrived_at {
                frame_arrived_at + frame_interval
            } else {
                advanced
            }
        }
        None => frame_arrived_at + frame_interval,
    };
    Some(next_slot)
}

#[cfg(test)]
mod cfr_pacing_tests {
    use super::*;

    #[test]
    fn first_frame_schedules_next_slot_one_interval_ahead() {
        let t0 = Instant::now();
        let interval = Duration::from_micros(8_333);
        let next = evaluate_real_frame_pacing(t0, interval, None, false, false, false)
            .expect("first frame must always be accepted");
        assert_eq!(next, t0 + interval);
    }

    #[test]
    fn cfr_120hz_never_drops_60hz_real_frames_after_synthetic_repeat() {
        let t0 = Instant::now();
        let cfr_interval = Duration::from_micros(8_333); // 120fps
        let slot = evaluate_real_frame_pacing(t0, cfr_interval, None, false, false, false);
        assert!(slot.is_some());

        // Simulate a synthetic CFR repeat firing at t = 8.33ms, pushing slot to 16.66ms,
        // and another repeat at t = 13.0ms pushing slot to 21.33ms while a real 60Hz KWin
        // frame arrives at t = 16.67ms (4.66ms before `slot`, outside the 2ms slack window).
        let synthetic_slot = Some(t0 + Duration::from_micros(21_333));
        let real_arrival = t0 + Duration::from_micros(16_667);
        let accepted = evaluate_real_frame_pacing(
            real_arrival,
            cfr_interval,
            synthetic_slot,
            true,
            false,
            true, // previous frame was a synthetic repeat
        );
        assert_eq!(
            accepted,
            Some(real_arrival + cfr_interval),
            "fresh real PipeWire frame must never be dropped after a synthetic CFR repeat"
        );
    }

    #[test]
    fn higher_refresh_real_frames_are_still_paced_to_target_fps() {
        let t0 = Instant::now();
        let target_60fps = Duration::from_micros(16_667);
        let slot = evaluate_real_frame_pacing(t0, target_60fps, None, false, false, false);
        // Real frame arriving 7ms later (144Hz monitor) when target is 60fps should be skipped
        let early_real = t0 + Duration::from_millis(7);
        assert_eq!(
            evaluate_real_frame_pacing(early_real, target_60fps, slot, true, false, false),
            None
        );
        // Real frame arriving at 15ms (within 2ms slack of 16.67ms) should be accepted
        let on_time_real = t0 + Duration::from_millis(15);
        assert!(
            evaluate_real_frame_pacing(on_time_real, target_60fps, slot, true, false, false)
                .is_some()
        );
    }
}
