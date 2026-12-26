use std::mem::ManuallyDrop;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use bytes::Bytes;
use prismlink_host_core::{
    CaptureEvent, CaptureSource, HostError, PipelineStep, VideoPipeline, VideoPipelineFactory,
};
use prismlink_media_common::{
    DisplayInfo, EncodedPacket, EncoderCapability, StreamVideoConfig, VideoCodec,
};
use tracing::{info, warn};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_VIDEO_ENCODER, D3D11_RESOURCE_MISC_SHARED,
    D3D11_TEXTURE2D_DESC, D3D11_USAGE_DEFAULT, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_CONTENT_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0, D3D11_VIDEO_PROCESSOR_STREAM,
    D3D11_VIDEO_USAGE_PLAYBACK_NORMAL, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11Device, ID3D11DeviceContext, ID3D11Texture2D,
    ID3D11VideoContext, ID3D11VideoDevice, ID3D11VideoProcessor, ID3D11VideoProcessorEnumerator,
    ID3D11VideoProcessorInputView, ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::Media::MediaFoundation::{
    ICodecAPI, IMFActivate, IMFAsyncCallback, IMFAsyncCallback_Impl, IMFAsyncResult,
    IMFDXGIDeviceManager, IMFMediaBuffer, IMFMediaEventGenerator, IMFMediaType, IMFSample,
    IMFShutdown, IMFTransform, METransformHaveOutput, METransformNeedInput,
    MF_E_NO_EVENTS_AVAILABLE, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_EVENT_FLAG_NO_WAIT, MF_MT_AVG_BITRATE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MF_TRANSFORM_ASYNC,
    MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION, MFASYNC_CALLBACK_QUEUE_MULTITHREADED,
    MFCreateDXGIDeviceManager, MFCreateDXGISurfaceBuffer, MFCreateMediaType, MFCreateMemoryBuffer,
    MFCreateSample, MFMediaType_Video, MFSTARTUP_NOSOCKET, MFStartup, MFT_CATEGORY_VIDEO_ENCODER,
    MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
    MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
    MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    MFT_MESSAGE_SET_D3D_MANAGER, MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES,
    MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO, MFTEnumEx, MFVideoFormat_AV1,
    MFVideoFormat_H264, MFVideoFormat_HEVC, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
};
use windows::Win32::System::Com::{
    COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::Variant::VARIANT;
use windows::core::{GUID, IUnknown, IUnknownImpl, Interface, Ref, implement};

use crate::capture_dxgi::{DxgiCaptureSource, enumerate_all_dxgi_displays};

// Standard Windows CodecAPI GUIDs (ICodecAPI low-latency encoder controls)
const CODECAPI_AV_LOW_LATENCY_MODE: GUID = GUID::from_u128(0x9c27891a_ed7a_40e1_88e8_b22727a024ee);
const CODECAPI_AV_ENC_COMMON_MEAN_BIT_RATE: GUID =
    GUID::from_u128(0xf7222374_2144_4815_b550_a37f8e12ee52);
const CODECAPI_AV_ENC_MPV_GOP_SIZE: GUID = GUID::from_u128(0x95f31b26_95a4_41aa_9303_246a7fc6eef1);
const CODECAPI_AV_ENC_VIDEO_FORCE_KEY_FRAME: GUID =
    GUID::from_u128(0x398c1b98_8353_475a_9ef2_8f265d260345);
const MFSAMPLE_EXTENSION_CLEAN_POINT: GUID =
    GUID::from_u128(0x9cdf01d8_a0f0_43ba_b077_eaa06cbd728a);

struct ThreadComGuard {
    should_uninit: bool,
}

impl Drop for ThreadComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe { CoUninitialize() };
        }
    }
}

thread_local! {
    /// Per-thread COM apartment guard ensuring every dedicated OS media / probe thread
    /// initializes COM cleanly before invoking Media Foundation / DXGI COM APIs (Audit #9).
    static THREAD_COM_INIT: ThreadComGuard = {
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        ThreadComGuard {
            should_uninit: hr.is_ok(),
        }
    };
}

static MF_STARTED: OnceLock<Result<(), String>> = OnceLock::new();

fn ensure_mf_started() -> Result<(), HostError> {
    THREAD_COM_INIT.with(|_| {});
    match MF_STARTED.get_or_init(|| unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).map_err(|e| format!("MFStartup failed: {e}"))
    }) {
        Ok(()) => Ok(()),
        Err(msg) => Err(HostError::Encoder(msg.clone())),
    }
}

fn codec_to_mf_guid(codec: VideoCodec) -> GUID {
    match codec {
        VideoCodec::H264 => MFVideoFormat_H264,
        VideoCodec::Hevc => MFVideoFormat_HEVC,
        VideoCodec::Av1 => MFVideoFormat_AV1,
    }
}

fn probe_mf_encoder_installed(codec: VideoCodec, hardware_only: bool) -> bool {
    if ensure_mf_started().is_err() {
        return false;
    }
    let out_info = MFT_REGISTER_TYPE_INFO {
        guidMajorType: MFMediaType_Video,
        guidSubtype: codec_to_mf_guid(codec),
    };
    let flags = if hardware_only {
        MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER
    } else {
        MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER
    };
    unsafe {
        let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count: u32 = 0;
        let ok = MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            flags,
            None,
            Some(&out_info),
            &mut activates,
            &mut count,
        )
        .is_ok();
        if !activates.is_null() {
            let slice = std::slice::from_raw_parts_mut(activates, count as usize);
            for item in slice {
                drop(item.take());
            }
            CoTaskMemFree(Some(activates.cast()));
        }
        ok && count > 0
    }
}

/// Windows zero-copy video pipeline factory (DXGI Desktop Duplication -> D3D11 VideoProcessor
/// BGRA->NV12 -> Hardware Media Foundation MFT sharing the exact `ID3D11Device`).
pub struct WindowsVideoPipelineFactory;

impl VideoPipelineFactory for WindowsVideoPipelineFactory {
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
        ensure_mf_started()?;
        initial.display_id = display_id;
        let capture = DxgiCaptureSource::new(display_id)?;
        let encoder = D3d11MfEncoder::new(
            capture.d3d11_device().clone(),
            capture.d3d11_context().clone(),
            &initial,
        )?;
        Ok(Box::new(WindowsZeroCopyPipeline {
            capture,
            encoder,
            config: initial,
            frame_id: 0,
            epoch: Instant::now(),
            last_gpu_tex: None,
            next_cfr_slot: None,
            last_encoded_at: None,
            has_pending_real_frame: false,
        }))
    }

    fn probe_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        Ok(enumerate_all_dxgi_displays()?
            .into_iter()
            .map(|d| d.info)
            .collect())
    }

    fn probe_encoder_capabilities(&self) -> Vec<EncoderCapability> {
        let mut caps = Vec::new();
        for codec in [VideoCodec::Hevc, VideoCodec::Av1, VideoCodec::H264] {
            let hw = probe_mf_encoder_installed(codec, true);
            let sw = !hw && probe_mf_encoder_installed(codec, false);
            if hw || sw {
                caps.push(EncoderCapability {
                    codec,
                    max_width: 3840,
                    max_height: 2160,
                    max_fps: if codec == VideoCodec::Av1 { 120 } else { 240 },
                    supports_yuv444: false,
                    supports_sw_yuv444: false,
                    // D3D11 VideoProcessor outputs 8-bit NV12; report HDR10 honestly until P010 is wired.
                    supports_hdr10: false,
                    hardware_accelerated: hw,
                    backend_label: if hw {
                        "windows-d3d11-hw-mft".into()
                    } else {
                        "windows-mf-sw-mft".into()
                    },
                });
            }
        }
        if caps.is_empty() {
            caps.push(EncoderCapability {
                codec: VideoCodec::H264,
                max_width: 1920,
                max_height: 1080,
                max_fps: 60,
                supports_yuv444: false,
                supports_sw_yuv444: false,
                supports_hdr10: false,
                hardware_accelerated: false,
                backend_label: "windows-mf-h264".into(),
            });
        }
        caps
    }
}

struct VPStreamGuard(D3D11_VIDEO_PROCESSOR_STREAM);

impl Drop for VPStreamGuard {
    fn drop(&mut self) {
        unsafe {
            ManuallyDrop::drop(&mut self.0.pInputSurface);
        }
    }
}

struct MftOutBufGuard([MFT_OUTPUT_DATA_BUFFER; 1]);

impl Drop for MftOutBufGuard {
    fn drop(&mut self) {
        unsafe {
            ManuallyDrop::drop(&mut self.0[0].pSample);
            ManuallyDrop::drop(&mut self.0[0].pEvents);
        }
    }
}

struct MfAsyncCounts {
    need_input: u32,
    have_output: u32,
}

struct MfAsyncEventState {
    closed: AtomicBool,
    counts: Mutex<MfAsyncCounts>,
    cv: Condvar,
}

impl MfAsyncEventState {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            closed: AtomicBool::new(false),
            counts: Mutex::new(MfAsyncCounts {
                need_input: 0,
                have_output: 0,
            }),
            cv: Condvar::new(),
        })
    }

    fn record_event(&self, ev_type: i32) {
        let mut counts = self.counts.lock().unwrap();
        if ev_type == METransformNeedInput.0 {
            counts.need_input = counts.need_input.saturating_add(1);
            self.cv.notify_all();
        } else if ev_type == METransformHaveOutput.0 {
            counts.have_output = counts.have_output.saturating_add(1);
            self.cv.notify_all();
        }
    }

    fn wait_input_or_output(&self, timeout: Duration) -> (u32, u32) {
        let guard = self.counts.lock().unwrap();
        if guard.need_input > 0 || guard.have_output > 0 {
            return (guard.need_input, guard.have_output);
        }
        let (guard, _) = self
            .cv
            .wait_timeout_while(guard, timeout, |c| {
                c.need_input == 0 && c.have_output == 0 && !self.closed.load(Ordering::Acquire)
            })
            .unwrap();
        (guard.need_input, guard.have_output)
    }

    fn take_need_input(&self) -> bool {
        let mut guard = self.counts.lock().unwrap();
        if guard.need_input > 0 {
            guard.need_input -= 1;
            true
        } else {
            false
        }
    }

    fn wait_and_take_output(&self, timeout: Duration) -> bool {
        let guard = self.counts.lock().unwrap();
        let (mut guard, _) = self
            .cv
            .wait_timeout_while(guard, timeout, |c| {
                c.have_output == 0 && !self.closed.load(Ordering::Acquire)
            })
            .unwrap();
        if guard.have_output > 0 {
            guard.have_output -= 1;
            true
        } else {
            false
        }
    }

    fn restore_have_output(&self) {
        let mut guard = self.counts.lock().unwrap();
        guard.have_output = guard.have_output.saturating_add(1);
        self.cv.notify_all();
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        let _guard = self.counts.lock().unwrap();
        self.cv.notify_all();
    }
}

#[implement(IMFAsyncCallback)]
struct MfEventCallback {
    state: Arc<MfAsyncEventState>,
}

impl IMFAsyncCallback_Impl for MfEventCallback_Impl {
    fn GetParameters(&self, pdwflags: *mut u32, pdwqueue: *mut u32) -> windows::core::Result<()> {
        unsafe {
            if !pdwflags.is_null() {
                *pdwflags = 0;
            }
            if !pdwqueue.is_null() {
                *pdwqueue = MFASYNC_CALLBACK_QUEUE_MULTITHREADED;
            }
        }
        Ok(())
    }

    fn Invoke(&self, pasyncresult: Ref<'_, IMFAsyncResult>) -> windows::core::Result<()> {
        if let Some(res) = pasyncresult.as_ref()
            && let Ok(unk) = unsafe { res.GetState() }
            && let Ok(eg) = unk.cast::<IMFMediaEventGenerator>()
        {
            if let Ok(ev) = unsafe { eg.EndGetEvent(res) } {
                let ev_type = unsafe { ev.GetType() }.unwrap_or(0) as i32;
                self.state.record_event(ev_type);
            }
            if !self.state.closed.load(Ordering::Acquire) {
                let cb: IMFAsyncCallback = self.to_interface();
                let _ = unsafe { eg.BeginGetEvent(&cb, &unk) };
            }
        }
        Ok(())
    }
}

struct D3d11MfEncoder {
    // Kept alive for the lifetime of the Media Foundation DXGI device manager / MFT.
    #[allow(dead_code)]
    device: ID3D11Device,
    #[allow(dead_code)]
    context: ID3D11DeviceContext,
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    vp_enum: ID3D11VideoProcessorEnumerator,
    vp: ID3D11VideoProcessor,
    /// Double-buffered NV12 GPU surfaces prevent async MFT input races on back-to-back frames.
    nv12_tex: [ID3D11Texture2D; 2],
    nv12_out_view: [ID3D11VideoProcessorOutputView; 2],
    nv12_slot: usize,
    /// Cached VideoProcessorInputView keyed by retained capture texture (eliminates per-frame
    /// CreateVideoProcessorInputView COM allocation while preventing raw-pointer ABA).
    cached_in_view: Option<(ID3D11Texture2D, ID3D11VideoProcessorInputView)>,
    /// Reusable output sample/buffer for MFTs that do not allocate output samples themselves.
    cached_out_sample: Option<(IMFSample, IMFMediaBuffer)>,
    _dxgi_mgr: IMFDXGIDeviceManager,
    mft: IMFTransform,
    event_gen: Option<IMFMediaEventGenerator>,
    async_state: Option<Arc<MfAsyncEventState>>,
    async_need_input: u32,
    async_have_output: u32,
    codec_api: Option<ICodecAPI>,
    codec: VideoCodec,
    src_width: u32,
    src_height: u32,
    width: u32,
    height: u32,
    fps: u32,
    is_hardware: bool,
    mft_provides_samples: bool,
    output_buf_size: u32,
}

impl D3d11MfEncoder {
    fn new(
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        cfg: &StreamVideoConfig,
    ) -> Result<Self, HostError> {
        ensure_mf_started()?;
        let width = cfg.width.clamp(128, 7680) & !1;
        let height = cfg.height.clamp(128, 4320) & !1;
        let fps = cfg.fps.clamp(15, 240);

        unsafe {
            // 1. D3D11 VideoProcessor for GPU-resident BGRA -> NV12 conversion
            let video_device: ID3D11VideoDevice = device.cast().map_err(|e| {
                HostError::Encoder(format!("ID3D11Device -> ID3D11VideoDevice cast: {e}"))
            })?;
            let video_context: ID3D11VideoContext = context.cast().map_err(|e| {
                HostError::Encoder(format!("ID3D11DeviceContext -> ID3D11VideoContext: {e}"))
            })?;
            let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputWidth: width,
                InputHeight: height,
                OutputWidth: width,
                OutputHeight: height,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
                ..Default::default()
            };
            let vp_enum = video_device
                .CreateVideoProcessorEnumerator(&content_desc)
                .map_err(|e| {
                    HostError::Encoder(format!("CreateVideoProcessorEnumerator failed: {e}"))
                })?;
            let vp = video_device
                .CreateVideoProcessor(&vp_enum, 0)
                .map_err(|e| HostError::Encoder(format!("CreateVideoProcessor failed: {e}")))?;

            let nv12_desc = D3D11_TEXTURE2D_DESC {
                Width: width,
                Height: height,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_NV12,
                SampleDesc: DXGI_SAMPLE_DESC {
                    Count: 1,
                    Quality: 0,
                },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_VIDEO_ENCODER.0) as u32,
                CPUAccessFlags: 0,
                MiscFlags: D3D11_RESOURCE_MISC_SHARED.0 as u32,
            };
            let create_nv12_pair =
                || -> Result<(ID3D11Texture2D, ID3D11VideoProcessorOutputView), HostError> {
                    let mut nv12_opt = None;
                    device
                        .CreateTexture2D(&nv12_desc, None, Some(&mut nv12_opt))
                        .map_err(|e| {
                            HostError::Encoder(format!("CreateTexture2D(NV12) failed: {e}"))
                        })?;
                    let tex = nv12_opt
                        .ok_or_else(|| HostError::Encoder("null NV12 GPU texture".into()))?;
                    let mut out_view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                        ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                        Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0::default(),
                    };
                    out_view_desc.Anonymous.Texture2D.MipSlice = 0;
                    let mut out_view_opt = None;
                    video_device
                        .CreateVideoProcessorOutputView(
                            &tex,
                            &vp_enum,
                            &out_view_desc,
                            Some(&mut out_view_opt),
                        )
                        .map_err(|e| {
                            HostError::Encoder(format!(
                                "CreateVideoProcessorOutputView failed: {e}"
                            ))
                        })?;
                    let view = out_view_opt.ok_or_else(|| {
                        HostError::Encoder("null NV12 VideoProcessorOutputView".into())
                    })?;
                    Ok((tex, view))
                };
            let (nv12_tex0, nv12_view0) = create_nv12_pair()?;
            let (nv12_tex1, nv12_view1) = create_nv12_pair()?;
            let nv12_tex = [nv12_tex0, nv12_tex1];
            let nv12_out_view = [nv12_view0, nv12_view1];

            // 2. Bind DXGI Device Manager to the exact capture ID3D11Device
            let mut reset_token: u32 = 0;
            let mut mgr_opt: Option<IMFDXGIDeviceManager> = None;
            MFCreateDXGIDeviceManager(&mut reset_token, &mut mgr_opt).map_err(|e| {
                HostError::Encoder(format!("MFCreateDXGIDeviceManager failed: {e}"))
            })?;
            let dxgi_mgr =
                mgr_opt.ok_or_else(|| HostError::Encoder("null IMFDXGIDeviceManager".into()))?;
            dxgi_mgr
                .ResetDevice(&device, reset_token)
                .map_err(|e| HostError::Encoder(format!("ResetDevice failed: {e}")))?;

            // 3. Instantiate hardware MFT (NVENC/AMF/QSV) or fallback sync MFT and unlock async HW MFTs
            let (mft, is_hardware) = Self::activate_encoder_mft(cfg.codec)?;
            let mut event_gen: Option<IMFMediaEventGenerator> = None;
            if let Ok(attrs) = mft.GetAttributes()
                && attrs.GetUINT32(&MF_TRANSFORM_ASYNC).unwrap_or(0) != 0
            {
                let _ = attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1);
                event_gen = mft.cast().ok();
            }
            let _ = mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, dxgi_mgr.as_raw() as usize);

            // Configure low-latency ICodecAPI properties
            let codec_api: Option<ICodecAPI> = mft.cast().ok();
            if let Some(ref api) = codec_api {
                let v_true = VARIANT::from(true);
                let _ = api.SetValue(&CODECAPI_AV_LOW_LATENCY_MODE, &v_true);
                let v_br = VARIANT::from(cfg.target_bitrate_kbps.saturating_mul(1000));
                let _ = api.SetValue(&CODECAPI_AV_ENC_COMMON_MEAN_BIT_RATE, &v_br);
                let v_gop = VARIANT::from(fps.saturating_mul(5));
                let _ = api.SetValue(&CODECAPI_AV_ENC_MPV_GOP_SIZE, &v_gop);
            }

            // Configure output media type (H.264 / HEVC / AV1)
            let out_type: IMFMediaType = MFCreateMediaType()
                .map_err(|e| HostError::Encoder(format!("MFCreateMediaType(out) failed: {e}")))?;
            out_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| HostError::Encoder(e.to_string()))?;
            out_type
                .SetGUID(&MF_MT_SUBTYPE, &codec_to_mf_guid(cfg.codec))
                .map_err(|e| HostError::Encoder(e.to_string()))?;
            out_type
                .SetUINT32(
                    &MF_MT_AVG_BITRATE,
                    cfg.target_bitrate_kbps.saturating_mul(1000),
                )
                .map_err(|e| HostError::Encoder(e.to_string()))?;
            out_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| HostError::Encoder(e.to_string()))?;
            out_type
                .SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | (height as u64))
                .map_err(|e| HostError::Encoder(e.to_string()))?;
            out_type
                .SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1u64)
                .map_err(|e| HostError::Encoder(e.to_string()))?;
            mft.SetOutputType(0, &out_type, 0)
                .map_err(|e| HostError::Encoder(format!("MFT SetOutputType failed: {e}")))?;

            // Configure input media type (NV12)
            let in_type: IMFMediaType = MFCreateMediaType()
                .map_err(|e| HostError::Encoder(format!("MFCreateMediaType(in) failed: {e}")))?;
            in_type
                .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                .map_err(|e| HostError::Encoder(e.to_string()))?;
            in_type
                .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                .map_err(|e| HostError::Encoder(e.to_string()))?;
            in_type
                .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                .map_err(|e| HostError::Encoder(e.to_string()))?;
            in_type
                .SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | (height as u64))
                .map_err(|e| HostError::Encoder(e.to_string()))?;
            in_type
                .SetUINT64(&MF_MT_FRAME_RATE, ((fps as u64) << 32) | 1u64)
                .map_err(|e| HostError::Encoder(e.to_string()))?;
            mft.SetInputType(0, &in_type, 0)
                .map_err(|e| HostError::Encoder(format!("MFT SetInputType failed: {e}")))?;

            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
            let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);

            // Attach event-driven IMFAsyncCallback to eliminate 300-400us GetEvent sleep polling.
            let mut async_state: Option<Arc<MfAsyncEventState>> = None;
            if let Some(ref eg) = event_gen
                && let Ok(unk) = eg.cast::<IUnknown>()
            {
                let st = MfAsyncEventState::new();
                let cb: IMFAsyncCallback = MfEventCallback { state: st.clone() }.into();
                if eg.BeginGetEvent(&cb, &unk).is_ok() {
                    async_state = Some(st);
                }
            }

            let out_info = mft.GetOutputStreamInfo(0).unwrap_or_default();
            let provides_mask = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0
                | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0) as u32;
            let mft_provides_samples = (out_info.dwFlags & provides_mask) != 0;
            let output_buf_size = out_info.cbSize.max(512 * 1024);

            info!(
                codec = ?cfg.codec,
                width,
                height,
                fps,
                is_hardware,
                async_mft = event_gen.is_some(),
                event_driven_async = async_state.is_some(),
                mft_provides_samples,
                "Windows D3D11 VideoProcessor -> Media Foundation encoder initialized"
            );

            Ok(Self {
                device,
                context,
                video_device,
                video_context,
                vp_enum,
                vp,
                nv12_tex,
                nv12_out_view,
                nv12_slot: 0,
                cached_in_view: None,
                cached_out_sample: None,
                _dxgi_mgr: dxgi_mgr,
                mft,
                event_gen,
                async_state,
                async_need_input: 0,
                async_have_output: 0,
                codec_api,
                codec: cfg.codec,
                src_width: width,
                src_height: height,
                width,
                height,
                fps,
                is_hardware,
                mft_provides_samples,
                output_buf_size,
            })
        }
    }

    unsafe fn activate_encoder_mft(codec: VideoCodec) -> Result<(IMFTransform, bool), HostError> {
        let out_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: codec_to_mf_guid(codec),
        };
        for (flags, is_hw) in [
            (
                MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_ASYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER,
                true,
            ),
            (MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_SORTANDFILTER, false),
        ] {
            let mut activates: *mut Option<IMFActivate> = std::ptr::null_mut();
            let mut count: u32 = 0;
            let enum_res = unsafe {
                MFTEnumEx(
                    MFT_CATEGORY_VIDEO_ENCODER,
                    flags,
                    None,
                    Some(&out_info),
                    &mut activates,
                    &mut count,
                )
            };
            if enum_res.is_ok() && !activates.is_null() && count > 0 {
                let slice = unsafe { std::slice::from_raw_parts_mut(activates, count as usize) };
                let mut chosen: Option<IMFTransform> = None;
                for act_opt in slice.iter_mut() {
                    if chosen.is_none()
                        && let Some(act) = act_opt.as_ref()
                        && let Ok(mft) = unsafe { act.ActivateObject::<IMFTransform>() }
                    {
                        chosen = Some(mft);
                    }
                    drop(act_opt.take());
                }
                unsafe { CoTaskMemFree(Some(activates.cast())) };
                if let Some(mft) = chosen {
                    return Ok((mft, is_hw));
                }
            } else if !activates.is_null() {
                unsafe { CoTaskMemFree(Some(activates.cast())) };
            }
        }
        Err(HostError::Encoder(format!(
            "no Media Foundation encoder MFT available for {codec:?}"
        )))
    }

    fn ensure_vp_input_size(&mut self, src_w: u32, src_h: u32) -> Result<(), HostError> {
        let sw = src_w.max(2);
        let sh = src_h.max(2);
        if sw == self.src_width && sh == self.src_height {
            return Ok(());
        }
        unsafe {
            let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputWidth: sw,
                InputHeight: sh,
                OutputWidth: self.width,
                OutputHeight: self.height,
                Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL,
                ..Default::default()
            };
            let vp_enum = self
                .video_device
                .CreateVideoProcessorEnumerator(&content_desc)
                .map_err(|e| {
                    HostError::Encoder(format!("CreateVideoProcessorEnumerator resize: {e}"))
                })?;
            let vp = self
                .video_device
                .CreateVideoProcessor(&vp_enum, 0)
                .map_err(|e| HostError::Encoder(format!("CreateVideoProcessor resize: {e}")))?;
            let mut out_view_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0::default(),
            };
            out_view_desc.Anonymous.Texture2D.MipSlice = 0;
            let make_view =
                |tex: &ID3D11Texture2D| -> Result<ID3D11VideoProcessorOutputView, HostError> {
                    let mut out_view_opt = None;
                    self.video_device
                        .CreateVideoProcessorOutputView(
                            tex,
                            &vp_enum,
                            &out_view_desc,
                            Some(&mut out_view_opt),
                        )
                        .map_err(|e| {
                            HostError::Encoder(format!(
                                "CreateVideoProcessorOutputView resize: {e}"
                            ))
                        })?;
                    out_view_opt.ok_or_else(|| {
                        HostError::Encoder("null resized NV12 VideoProcessorOutputView".into())
                    })
                };
            let v0 = make_view(&self.nv12_tex[0])?;
            let v1 = make_view(&self.nv12_tex[1])?;
            self.vp_enum = vp_enum;
            self.vp = vp;
            self.nv12_out_view = [v0, v1];
            self.cached_in_view = None;
            self.src_width = sw;
            self.src_height = sh;
        }
        Ok(())
    }

    fn pump_async_events(&mut self) {
        let Some(ref eg) = self.event_gen else {
            return;
        };
        unsafe {
            loop {
                match eg.GetEvent(MF_EVENT_FLAG_NO_WAIT) {
                    Ok(ev) => match ev.GetType().unwrap_or(0) as i32 {
                        t if t == METransformNeedInput.0 => {
                            self.async_need_input = self.async_need_input.saturating_add(1);
                        }
                        t if t == METransformHaveOutput.0 => {
                            self.async_have_output = self.async_have_output.saturating_add(1);
                        }
                        _ => {}
                    },
                    Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => break,
                    Err(_) => break,
                }
            }
        }
    }

    fn renegotiate_output_type(&mut self) {
        unsafe {
            if let Ok(mt) = self.mft.GetOutputAvailableType(0, 0)
                && self.mft.SetOutputType(0, &mt, 0).is_ok()
                && let Ok(out_info) = self.mft.GetOutputStreamInfo(0)
            {
                let provides_mask = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0
                    | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0)
                    as u32;
                self.mft_provides_samples = (out_info.dwFlags & provides_mask) != 0;
                self.output_buf_size = out_info.cbSize.max(512 * 1024);
                self.cached_out_sample = None;
            }
        }
    }

    fn update_bitrate(&mut self, bitrate_kbps: u32) {
        if let Some(ref api) = self.codec_api {
            let v_br = VARIANT::from(bitrate_kbps.clamp(500, 200_000).saturating_mul(1000));
            unsafe {
                let _ = api.SetValue(&CODECAPI_AV_ENC_COMMON_MEAN_BIT_RATE, &v_br);
            }
        }
    }

    fn encode_texture(
        &mut self,
        bgra_tex: &ID3D11Texture2D,
        frame_id: u32,
        capture_ts_us: u64,
        force_idr: bool,
    ) -> Result<Option<EncodedPacket>, HostError> {
        let mut src_desc = D3D11_TEXTURE2D_DESC::default();
        unsafe { bgra_tex.GetDesc(&mut src_desc) };
        self.ensure_vp_input_size(src_desc.Width, src_desc.Height)?;

        unsafe {
            let t_conv = Instant::now();
            // 1. GPU-resident BGRA -> NV12 VideoProcessorBlt (zero CPU readback, cached input view!)
            let in_view = if let Some((ref cached_tex, ref view)) = self.cached_in_view
                && cached_tex.as_raw() == bgra_tex.as_raw()
            {
                view.clone()
            } else {
                let mut in_view_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0::default(),
                };
                in_view_desc.Anonymous.Texture2D.MipSlice = 0;
                in_view_desc.Anonymous.Texture2D.ArraySlice = 0;
                let mut in_view_opt = None;
                self.video_device
                    .CreateVideoProcessorInputView(
                        bgra_tex,
                        &self.vp_enum,
                        &in_view_desc,
                        Some(&mut in_view_opt),
                    )
                    .map_err(|e| {
                        HostError::Encoder(format!("CreateVideoProcessorInputView failed: {e}"))
                    })?;
                let view = in_view_opt
                    .ok_or_else(|| HostError::Encoder("null VideoProcessorInputView".into()))?;
                self.cached_in_view = Some((bgra_tex.clone(), view.clone()));
                view
            };
            let stream_guard = VPStreamGuard(D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(Some(in_view)),
                ..Default::default()
            });
            let slot = self.nv12_slot;
            self.nv12_slot = (slot + 1) & 1;
            let blt_res = self.video_context.VideoProcessorBlt(
                &self.vp,
                &self.nv12_out_view[slot],
                0,
                std::slice::from_ref(&stream_guard.0),
            );
            drop(stream_guard);
            let convert_us = t_conv.elapsed().as_micros() as u32;
            blt_res.map_err(|e| HostError::Encoder(format!("VideoProcessorBlt failed: {e}")))?;

            let t_enc = Instant::now();
            let should_feed_input = if let Some(ref st) = self.async_state {
                let (need_in, _) = st.wait_input_or_output(Duration::from_millis(4));
                need_in > 0 && st.take_need_input()
            } else if self.event_gen.is_some() {
                self.pump_async_events();
                if self.async_need_input == 0 && self.async_have_output == 0 {
                    for _ in 0..8 {
                        std::thread::sleep(Duration::from_micros(400));
                        self.pump_async_events();
                        if self.async_need_input > 0 || self.async_have_output > 0 {
                            break;
                        }
                    }
                }
                if self.async_need_input > 0 {
                    self.async_need_input -= 1;
                    true
                } else {
                    false
                }
            } else {
                true
            };

            if should_feed_input {
                if force_idr && let Some(ref api) = self.codec_api {
                    let v_one = VARIANT::from(1u32);
                    let _ = api.SetValue(&CODECAPI_AV_ENC_VIDEO_FORCE_KEY_FRAME, &v_one);
                }

                let in_sample: IMFSample = MFCreateSample()
                    .map_err(|e| HostError::Encoder(format!("MFCreateSample failed: {e}")))?;
                let dxgi_buf: IMFMediaBuffer = MFCreateDXGISurfaceBuffer(
                    &ID3D11Texture2D::IID,
                    &self.nv12_tex[slot],
                    0,
                    false,
                )
                .map_err(|e| {
                    HostError::Encoder(format!("MFCreateDXGISurfaceBuffer failed: {e}"))
                })?;
                in_sample
                    .AddBuffer(&dxgi_buf)
                    .map_err(|e| HostError::Encoder(format!("AddBuffer failed: {e}")))?;
                let _ = in_sample.SetSampleTime((capture_ts_us * 10) as i64);
                let _ = in_sample.SetSampleDuration((10_000_000 / self.fps.max(1)) as i64);

                self.mft
                    .ProcessInput(0, &in_sample, 0)
                    .map_err(|e| HostError::Encoder(format!("MFT ProcessInput failed: {e}")))?;
            }

            if let Some(ref st) = self.async_state {
                if !st.wait_and_take_output(Duration::from_millis(4)) {
                    return Ok(None);
                }
            } else if self.event_gen.is_some() {
                self.pump_async_events();
                if self.async_have_output == 0 {
                    for _ in 0..8 {
                        std::thread::sleep(Duration::from_micros(300));
                        self.pump_async_events();
                        if self.async_have_output > 0 {
                            break;
                        }
                    }
                }
                if self.async_have_output == 0 {
                    return Ok(None);
                }
                self.async_have_output -= 1;
            }

            let mut out_guard = None;
            for attempt in 0..2 {
                let provided_sample: Option<IMFSample> = if self.mft_provides_samples {
                    None
                } else {
                    if self.cached_out_sample.is_none() {
                        let s: IMFSample = MFCreateSample().map_err(|e| {
                            HostError::Encoder(format!("MFCreateSample(out) failed: {e}"))
                        })?;
                        let b: IMFMediaBuffer = MFCreateMemoryBuffer(self.output_buf_size)
                            .map_err(|e| {
                                HostError::Encoder(format!("MFCreateMemoryBuffer failed: {e}"))
                            })?;
                        s.AddBuffer(&b).map_err(|e| {
                            HostError::Encoder(format!("AddBuffer(out) failed: {e}"))
                        })?;
                        self.cached_out_sample = Some((s, b));
                    }
                    let (ref s, ref b) = *self.cached_out_sample.as_ref().unwrap();
                    let _ = b.SetCurrentLength(0);
                    Some(s.clone())
                };

                let mut guard = MftOutBufGuard([MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
                    pSample: ManuallyDrop::new(provided_sample),
                    dwStatus: 0,
                    pEvents: ManuallyDrop::new(None),
                }]);
                let mut status: u32 = 0;
                match self.mft.ProcessOutput(0, &mut guard.0, &mut status) {
                    Ok(()) => {
                        out_guard = Some(guard);
                        break;
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                        return Ok(None);
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                        warn!(
                            attempt,
                            "Windows MFT signaled stream change; renegotiating output type and retrying"
                        );
                        drop(guard);
                        self.renegotiate_output_type();
                        if attempt == 1 {
                            if let Some(ref st) = self.async_state {
                                st.restore_have_output();
                            } else if self.event_gen.is_some() {
                                self.async_have_output = self.async_have_output.saturating_add(1);
                            }
                            return Ok(None);
                        }
                    }
                    Err(e) => {
                        return Err(HostError::Encoder(format!("MFT ProcessOutput failed: {e}")));
                    }
                }
            }
            let Some(out_guard) = out_guard else {
                return Ok(None);
            };

            let encode_us = t_enc.elapsed().as_micros() as u32;
            let Some(sample_ref) = out_guard.0[0].pSample.as_ref() else {
                return Ok(None);
            };
            let clean_point = sample_ref
                .GetUINT32(&MFSAMPLE_EXTENSION_CLEAN_POINT)
                .unwrap_or(0)
                != 0;
            let merged_buf = sample_ref
                .ConvertToContiguousBuffer()
                .map_err(|e| HostError::Encoder(format!("ConvertToContiguousBuffer: {e}")))?;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            let mut cur_len: u32 = 0;
            merged_buf
                .Lock(&mut ptr, None, Some(&mut cur_len))
                .map_err(|e| HostError::Encoder(format!("IMFMediaBuffer::Lock failed: {e}")))?;
            let payload = if !ptr.is_null() && cur_len > 0 {
                Bytes::copy_from_slice(std::slice::from_raw_parts(ptr, cur_len as usize))
            } else {
                Bytes::new()
            };
            let _ = merged_buf.Unlock();

            if payload.is_empty() {
                return Ok(None);
            }
            // Do NOT blindly OR `force_idr` when MFT emits an earlier buffered P-frame:
            // inspect MFSAMPLE_EXTENSION_CLEAN_POINT or actual Annex-B IDR NAL headers.
            let is_idr = clean_point || annexb_payload_is_idr(&payload, self.codec, force_idr);
            Ok(Some(EncodedPacket {
                stream_id: 0,
                frame_id,
                capture_ts_us,
                capture_duration_us: 0,
                convert_duration_us: convert_us,
                encode_duration_us: encode_us,
                is_software_encoder: !self.is_hardware,
                codec: self.codec,
                is_idr,
                has_codec_config: is_idr,
                payload,
            }))
        }
    }
}

impl Drop for D3d11MfEncoder {
    fn drop(&mut self) {
        if let Some(ref st) = self.async_state {
            st.close();
        }
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            if let Ok(shutdown) = self.mft.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
        }
    }
}

/// Inspect Annex-B start-code delimited NAL units to detect true H.264/HEVC IDR keyframes
/// when a Windows Media Foundation MFT omits `MFSAMPLE_EXTENSION_CLEAN_POINT`.
fn annexb_payload_is_idr(payload: &[u8], codec: VideoCodec, fallback_for_av1: bool) -> bool {
    match codec {
        VideoCodec::Av1 => fallback_for_av1,
        VideoCodec::H264 | VideoCodec::Hevc => {
            let mut i = 0usize;
            while i + 4 <= payload.len() {
                let sc_len = if payload[i..].starts_with(&[0, 0, 0, 1]) {
                    4
                } else if payload[i..].starts_with(&[0, 0, 1]) {
                    3
                } else {
                    i += 1;
                    continue;
                };
                let nal_idx = i + sc_len;
                if nal_idx < payload.len() {
                    let hdr = payload[nal_idx];
                    let is_idr = match codec {
                        VideoCodec::H264 => (hdr & 0x1F) == 5,
                        VideoCodec::Hevc => {
                            let nal_type = (hdr >> 1) & 0x3F;
                            (19..=21).contains(&nal_type)
                        }
                        VideoCodec::Av1 => false,
                    };
                    if is_idr {
                        return true;
                    }
                }
                i = nal_idx + 1;
            }
            false
        }
    }
}

struct WindowsZeroCopyPipeline {
    capture: DxgiCaptureSource,
    encoder: D3d11MfEncoder,
    config: StreamVideoConfig,
    frame_id: u32,
    epoch: Instant,
    /// Retained GPU-resident `ID3D11Texture2D` (COM AddRef only, zero copy) for CFR idle pacing.
    last_gpu_tex: Option<ID3D11Texture2D>,
    next_cfr_slot: Option<Instant>,
    last_encoded_at: Option<Instant>,
    /// True when a fresh DXGI real frame arrived ahead of `next_cfr_slot` and was cached in
    /// `last_gpu_tex` to be encoded right on the next strict CFR slot beat (zero double-fire,
    /// zero dropped static tail frame).
    has_pending_real_frame: bool,
}

impl VideoPipeline for WindowsZeroCopyPipeline {
    fn backend_name(&self) -> &'static str {
        if self.encoder.is_hardware {
            "windows-dxgi-d3d11-hw-mft"
        } else {
            "windows-dxgi-mf-sw-mft"
        }
    }

    fn list_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        self.capture.list_displays()
    }

    fn reconfigure(&mut self, config: StreamVideoConfig) -> Result<(), HostError> {
        if config.display_id != self.config.display_id {
            self.capture = DxgiCaptureSource::new(config.display_id)?;
            self.last_gpu_tex = None;
        }
        self.encoder = D3d11MfEncoder::new(
            self.capture.d3d11_device().clone(),
            self.capture.d3d11_context().clone(),
            &config,
        )?;
        self.config = config;
        self.next_cfr_slot = None;
        self.last_encoded_at = None;
        self.has_pending_real_frame = false;
        Ok(())
    }

    fn step(&mut self, timeout: Duration, force_idr: bool) -> Result<PipelineStep, HostError> {
        let t_cap = Instant::now();
        let target_fps = self.config.fps.clamp(15, 360);
        let frame_interval = Duration::from_secs_f64(1.0 / f64::from(target_fps));
        let repeat_grace = Duration::from_micros(1_500).min(frame_interval / 4);
        let early_slack = Duration::from_micros(1_500).min(frame_interval / 6);
        // Pace `GdiFallback` (which has no OS vsync wait) so it never spins at 100% CPU/GPU.
        if self.capture.is_gdi_fallback()
            && let Some(slot) = self.next_cfr_slot
        {
            let now = Instant::now();
            if now < slot {
                let wait = slot.saturating_duration_since(now).min(timeout);
                if !wait.is_zero() {
                    std::thread::sleep(wait);
                }
            }
        }
        let cfr_due_deadline = self.next_cfr_slot.map(|slot| {
            if self.has_pending_real_frame {
                slot
            } else {
                slot + repeat_grace
            }
        });
        let wait_timeout = if self.config.constant_fps && self.last_gpu_tex.is_some() {
            let base = cfr_due_deadline
                .map(|deadline| {
                    deadline
                        .saturating_duration_since(Instant::now())
                        .min(timeout)
                })
                .unwrap_or_else(|| timeout.min(frame_interval));
            if force_idr {
                base.min(Duration::from_millis(1))
            } else {
                base
            }
        } else if force_idr && self.last_gpu_tex.is_some() {
            timeout.min(Duration::from_millis(1))
        } else {
            timeout
        };
        match self.capture.acquire_frame(wait_timeout)? {
            CaptureEvent::Frame(gpu_tex) => {
                let cap_us = t_cap.elapsed().as_micros() as u32;
                let frame_arrived_at = Instant::now();
                self.last_gpu_tex = Some(gpu_tex.clone());
                let accept = if self.frame_id == 0 || force_idr {
                    self.next_cfr_slot = Some(frame_arrived_at + frame_interval);
                    true
                } else {
                    match self.next_cfr_slot {
                        None => {
                            self.next_cfr_slot = Some(frame_arrived_at + frame_interval);
                            true
                        }
                        Some(slot) if frame_arrived_at + early_slack >= slot => {
                            let next = slot + frame_interval;
                            self.next_cfr_slot = Some(if next > frame_arrived_at {
                                next
                            } else {
                                frame_arrived_at + frame_interval
                            });
                            true
                        }
                        Some(_) => {
                            if self.config.constant_fps {
                                // Cache latest real frame in `last_gpu_tex` and emit cleanly right on `slot`.
                                self.has_pending_real_frame = true;
                            }
                            false
                        }
                    }
                };
                if !accept {
                    return Ok(PipelineStep::Idle);
                }
                self.has_pending_real_frame = false;
                self.last_encoded_at = Some(frame_arrived_at);
                let next_frame_id = self.frame_id.wrapping_add(1).max(1);
                let ts_us = self.epoch.elapsed().as_micros() as u64;
                let idr = force_idr || self.frame_id == 0;
                match self
                    .encoder
                    .encode_texture(&gpu_tex, next_frame_id, ts_us, idr)?
                {
                    Some(mut pkt) => {
                        self.frame_id = next_frame_id;
                        pkt.capture_duration_us = cap_us;
                        Ok(PipelineStep::Encoded(pkt))
                    }
                    None => Ok(PipelineStep::Idle),
                }
            }
            CaptureEvent::Timeout => {
                if (self.config.constant_fps || force_idr) && self.last_gpu_tex.is_some() {
                    let mut now = Instant::now();
                    let idr_min_gap = frame_interval.min(Duration::from_millis(16));
                    let idr_due = force_idr
                        && self
                            .last_encoded_at
                            .is_none_or(|t| now.saturating_duration_since(t) >= idr_min_gap);
                    if self.config.constant_fps
                        && !idr_due
                        && let Some(deadline) = cfr_due_deadline
                        && now < deadline
                    {
                        let rem = deadline.saturating_duration_since(now);
                        if rem <= Duration::from_millis(1) {
                            std::thread::sleep(rem);
                            now = Instant::now();
                            // Mandatory non-blocking re-poll after sub-ms sleep so any real DXGI
                            // frame that arrived during sleep supersedes a stale repeat texture.
                            if let Ok(CaptureEvent::Frame(fresh_tex)) =
                                self.capture.acquire_frame(Duration::ZERO)
                            {
                                self.last_gpu_tex = Some(fresh_tex);
                            }
                        }
                    }
                    let cfr_due = self.config.constant_fps
                        && cfr_due_deadline.is_none_or(|deadline| now >= deadline);
                    if idr_due || cfr_due {
                        let tex = self.last_gpu_tex.clone().unwrap();
                        let next_frame_id = self.frame_id.wrapping_add(1).max(1);
                        let ts_us = self.epoch.elapsed().as_micros() as u64;
                        self.last_encoded_at = Some(now);
                        self.has_pending_real_frame = false;
                        if self.config.constant_fps {
                            self.next_cfr_slot = Some(match self.next_cfr_slot {
                                Some(prev) if prev + frame_interval > now => prev + frame_interval,
                                _ => now + frame_interval,
                            });
                        }
                        let want_idr = force_idr || self.frame_id == 0;
                        if let Some(pkt) =
                            self.encoder
                                .encode_texture(&tex, next_frame_id, ts_us, want_idr)?
                        {
                            self.frame_id = next_frame_id;
                            return Ok(PipelineStep::Encoded(pkt));
                        }
                    }
                }
                Ok(PipelineStep::Idle)
            }
            CaptureEvent::ModeChanged(d) => {
                self.last_gpu_tex = None;
                self.next_cfr_slot = None;
                self.has_pending_real_frame = false;
                Ok(PipelineStep::TopologyChanged(d))
            }
            CaptureEvent::SourceLost => {
                self.last_gpu_tex = None;
                self.next_cfr_slot = None;
                self.has_pending_real_frame = false;
                Ok(PipelineStep::RecoverableReset)
            }
        }
    }

    fn update_bitrate(&mut self, bitrate_kbps: u32) -> Result<(), HostError> {
        self.config.target_bitrate_kbps = bitrate_kbps;
        self.encoder.update_bitrate(bitrate_kbps);
        Ok(())
    }
}
