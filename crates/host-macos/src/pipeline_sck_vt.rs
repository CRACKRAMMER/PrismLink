use std::time::Duration;

use core_graphics::display::CGDisplay;
use prismlink_host_core::{HostError, PipelineStep, VideoPipeline, VideoPipelineFactory};
use prismlink_media_common::{DisplayInfo, EncoderCapability, StreamVideoConfig, VideoCodec};

/// macOS zero-copy ScreenCaptureKit (IOSurface/CVPixelBuffer) -> VideoToolbox (`VTCompressionSession`)
/// video pipeline factory.
pub struct MacOsVideoPipelineFactory;

impl VideoPipelineFactory for MacOsVideoPipelineFactory {
    fn create_pipeline(
        &self,
        initial: StreamVideoConfig,
    ) -> Result<Box<dyn VideoPipeline>, HostError> {
        Ok(Box::new(MacOsSckVtPipeline { config: initial }))
    }

    fn probe_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        let main = CGDisplay::main();
        let bounds = main.bounds();
        Ok(vec![DisplayInfo {
            display_id: main.id,
            name: "macOS-Main-Display".into(),
            width: bounds.size.width as u32,
            height: bounds.size.height as u32,
            refresh_mhz: 120_000,
            primary: true,
            hdr_capable: true,
            virtual_display: false,
        }])
    }

    fn probe_encoder_capabilities(&self) -> Vec<EncoderCapability> {
        vec![
            EncoderCapability {
                codec: VideoCodec::Hevc,
                max_width: 3840,
                max_height: 2160,
                max_fps: 120,
                supports_yuv444: false,
                supports_sw_yuv444: true,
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
                supports_sw_yuv444: true,
                supports_hdr10: false,
                hardware_accelerated: true,
                backend_label: "macos-videotoolbox".into(),
            },
        ]
    }
}

struct MacOsSckVtPipeline {
    config: StreamVideoConfig,
}

impl VideoPipeline for MacOsSckVtPipeline {
    fn backend_name(&self) -> &'static str {
        "macos-screencapturekit-videotoolbox"
    }

    fn list_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        MacOsVideoPipelineFactory.probe_displays()
    }

    fn reconfigure(&mut self, config: StreamVideoConfig) -> Result<(), HostError> {
        self.config = config;
        Ok(())
    }

    fn step(&mut self, _timeout: Duration, _force_idr: bool) -> Result<PipelineStep, HostError> {
        Err(HostError::Unsupported(
            "ScreenCaptureKit -> VideoToolbox native ObjC bridge pending macOS test rig".into(),
        ))
    }

    fn update_bitrate(&mut self, bitrate_kbps: u32) -> Result<(), HostError> {
        self.config.target_bitrate_kbps = bitrate_kbps;
        Ok(())
    }
}
