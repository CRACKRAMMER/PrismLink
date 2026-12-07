use std::ffi::c_void;
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use core_graphics::display::CGDisplay;
use crossbeam_channel::{Receiver, Sender};
use prismlink_host_core::{HostError, PipelineStep, VideoPipeline, VideoPipelineFactory};
use prismlink_media_common::{
    ColorSpace, DisplayInfo, EncodedPacket, EncoderCapability, StreamVideoConfig, VideoCodec,
};
use tracing::info;

type PlMacVideoCallback = unsafe extern "C" fn(
    userdata: *mut c_void,
    annexb_data: *const u8,
    len: usize,
    pts_us: u64,
    is_idr: i32,
    encode_us: u32,
);

type PlMacAudioCallback = unsafe extern "C" fn(
    userdata: *mut c_void,
    interleaved_pcm: *const f32,
    sample_count: u32,
    sample_rate: u32,
    channels: u16,
);

unsafe extern "C" {
    pub(crate) fn pl_sck_vt_create(
        display_id: u32,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_kbps: u32,
        codec_id: u32,
        hdr10: i32,
        constant_fps: i32,
        video_cb: Option<PlMacVideoCallback>,
        video_userdata: *mut c_void,
        audio_cb: Option<PlMacAudioCallback>,
        audio_userdata: *mut c_void,
    ) -> *mut c_void;
    pub(crate) fn pl_sck_vt_update_bitrate(opaque: *mut c_void, bitrate_kbps: u32);
    pub(crate) fn pl_sck_vt_force_idr(opaque: *mut c_void);
    pub(crate) fn pl_sck_vt_destroy(opaque: *mut c_void);
}

struct VideoCbCtx {
    tx: Sender<EncodedPacket>,
    codec: VideoCodec,
    frame_counter: AtomicU32,
}

unsafe extern "C" fn on_mac_encoded_video(
    userdata: *mut c_void,
    annexb_data: *const u8,
    len: usize,
    pts_us: u64,
    is_idr: i32,
    encode_us: u32,
) {
    if userdata.is_null() || annexb_data.is_null() || len == 0 {
        return;
    }
    let ctx = unsafe { &*(userdata as *const VideoCbCtx) };
    let frame_id = ctx
        .frame_counter
        .fetch_add(1, Ordering::Relaxed)
        .wrapping_add(1)
        .max(1);
    let data = unsafe { slice::from_raw_parts(annexb_data, len) };
    let idr = is_idr != 0;
    let _ = ctx.tx.try_send(EncodedPacket {
        stream_id: 0,
        frame_id,
        capture_ts_us: pts_us,
        capture_duration_us: 300,
        convert_duration_us: 0,
        encode_duration_us: encode_us,
        is_software_encoder: false,
        codec: ctx.codec,
        is_idr: idr,
        has_codec_config: idr,
        payload: Bytes::copy_from_slice(data),
    });
}

/// Enumerate all active macOS CoreGraphics displays via `CGGetActiveDisplayList`.
pub fn enumerate_macos_displays() -> Vec<DisplayInfo> {
    let main_id = CGDisplay::main().id;
    let ids = CGDisplay::active_displays().unwrap_or_else(|_| vec![main_id]);
    ids.into_iter()
        .enumerate()
        .map(|(idx, cg_id)| {
            let disp = CGDisplay::new(cg_id);
            let bounds = disp.bounds();
            let refresh_mhz = disp
                .display_mode()
                .map(|m| {
                    let r = m.refresh_rate();
                    if r > 1.0 {
                        (r * 1000.0).round() as u32
                    } else {
                        60_000
                    }
                })
                .unwrap_or(60_000);
            DisplayInfo {
                display_id: cg_id,
                name: if cg_id == main_id {
                    "macOS-Main-Display".into()
                } else {
                    format!("macOS-Display-{}", idx + 1)
                },
                width: (bounds.size.width as u32).max(640),
                height: (bounds.size.height as u32).max(360),
                refresh_mhz,
                primary: cg_id == main_id,
                hdr_capable: true,
                virtual_display: false,
            }
        })
        .collect()
}

/// macOS zero-copy ScreenCaptureKit (IOSurface/CVPixelBuffer) -> VideoToolbox (`VTCompressionSession`)
/// video pipeline factory.
pub struct MacOsVideoPipelineFactory;

impl VideoPipelineFactory for MacOsVideoPipelineFactory {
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
        initial.display_id = if display_id == 0 {
            CGDisplay::main().id
        } else {
            display_id
        };
        let pipeline = MacOsSckVtPipeline::start(initial)?;
        Ok(Box::new(pipeline))
    }

    fn probe_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        Ok(enumerate_macos_displays())
    }

    fn probe_encoder_capabilities(&self) -> Vec<EncoderCapability> {
        // Honestly report VideoToolbox hardware encoder capabilities:
        // macOS Apple Silicon / Intel VideoToolbox provides H.264 & HEVC (10-bit HDR10 on HEVC),
        // without hardware AV1 encoding or SW 4:4:4 fallback in `sck_vt_bridge.m`.
        vec![
            EncoderCapability {
                codec: VideoCodec::Hevc,
                max_width: 3840,
                max_height: 2160,
                max_fps: 120,
                supports_yuv444: false,
                supports_sw_yuv444: false,
                supports_hdr10: true,
                hardware_accelerated: true,
                backend_label: "macos-videotoolbox".into(),
            },
            EncoderCapability {
                codec: VideoCodec::H264,
                max_width: 3840,
                max_height: 2160,
                max_fps: 120,
                supports_yuv444: false,
                supports_sw_yuv444: false,
                supports_hdr10: false,
                hardware_accelerated: true,
                backend_label: "macos-videotoolbox".into(),
            },
        ]
    }
}

struct MacOsSckVtPipeline {
    config: StreamVideoConfig,
    raw_session: *mut c_void,
    _cb_ctx: Box<VideoCbCtx>,
    pkt_rx: Receiver<EncodedPacket>,
    _started_at: Instant,
}

impl MacOsSckVtPipeline {
    fn start(config: StreamVideoConfig) -> Result<Self, HostError> {
        let (tx, pkt_rx) = crossbeam_channel::bounded::<EncodedPacket>(4);
        let mut cb_ctx = Box::new(VideoCbCtx {
            tx,
            codec: config.codec,
            frame_counter: AtomicU32::new(0),
        });
        let codec_id = match config.codec {
            VideoCodec::H264 => 1,
            VideoCodec::Hevc => 2,
            VideoCodec::Av1 => 3,
        };
        let hdr10 = i32::from(config.color_space == ColorSpace::Bt2020Hdr10);
        let constant_fps = i32::from(config.constant_fps);
        let raw = unsafe {
            pl_sck_vt_create(
                config.display_id,
                config.width.clamp(320, 7680),
                config.height.clamp(240, 4320),
                config.fps.clamp(15, 240),
                config.target_bitrate_kbps.clamp(1_000, 200_000),
                codec_id,
                hdr10,
                constant_fps,
                Some(on_mac_encoded_video),
                (&mut *cb_ctx as *mut VideoCbCtx).cast::<c_void>(),
                None,
                ptr::null_mut(),
            )
        };
        if raw.is_null() {
            return Err(HostError::Capture(
                "ScreenCaptureKit -> VideoToolbox session init failed (verify Screen Recording TCC permission)".into(),
            ));
        }
        info!(
            display_id = config.display_id,
            width = config.width,
            height = config.height,
            fps = config.fps,
            codec = ?config.codec,
            "macOS ScreenCaptureKit -> VideoToolbox zero-copy pipeline active"
        );
        Ok(Self {
            config,
            raw_session: raw,
            _cb_ctx: cb_ctx,
            pkt_rx,
            _started_at: Instant::now(),
        })
    }

    fn stop_raw(&mut self) {
        if !self.raw_session.is_null() {
            unsafe { pl_sck_vt_destroy(self.raw_session) };
            self.raw_session = ptr::null_mut();
        }
    }
}

impl Drop for MacOsSckVtPipeline {
    fn drop(&mut self) {
        self.stop_raw();
    }
}

impl VideoPipeline for MacOsSckVtPipeline {
    fn backend_name(&self) -> &'static str {
        "macos-screencapturekit-videotoolbox"
    }

    fn list_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        Ok(enumerate_macos_displays())
    }

    fn reconfigure(&mut self, config: StreamVideoConfig) -> Result<(), HostError> {
        self.stop_raw();
        let next = Self::start(config)?;
        *self = next;
        Ok(())
    }

    fn step(&mut self, timeout: Duration, force_idr: bool) -> Result<PipelineStep, HostError> {
        if force_idr && !self.raw_session.is_null() {
            unsafe { pl_sck_vt_force_idr(self.raw_session) };
        }
        match self.pkt_rx.recv_timeout(timeout) {
            Ok(pkt) => Ok(PipelineStep::Encoded(pkt)),
            Err(e) if e.is_timeout() => Ok(PipelineStep::Idle),
            Err(_) => Ok(PipelineStep::RecoverableReset),
        }
    }

    fn update_bitrate(&mut self, bitrate_kbps: u32) -> Result<(), HostError> {
        self.config.target_bitrate_kbps = bitrate_kbps;
        if !self.raw_session.is_null() {
            unsafe { pl_sck_vt_update_bitrate(self.raw_session, bitrate_kbps) };
        }
        Ok(())
    }
}
