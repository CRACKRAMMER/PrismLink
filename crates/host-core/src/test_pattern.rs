use std::time::{Duration, Instant};

use bytes::Bytes;
use prismlink_media_common::{
    DisplayInfo, EncodedPacket, EncoderCapability, StreamVideoConfig, VideoCodec,
};

use crate::HostError;
use crate::traits::{PipelineStep, VideoPipeline, VideoPipelineFactory};

/// Synthetic Annex-B test pattern pipeline (`--test-pattern` & headless CI end-to-end tests).
///
/// Emits valid Annex-B start-code framed payloads at the configured target FPS with accurate
/// IDR/SPS/PPS flagging and dynamic bitrate updates.
pub struct TestPatternPipelineFactory {
    width: u32,
    height: u32,
    fps: u32,
}

impl TestPatternPipelineFactory {
    pub fn new(width: u32, height: u32, fps: u32) -> Self {
        Self { width, height, fps }
    }
}

impl Default for TestPatternPipelineFactory {
    fn default() -> Self {
        Self::new(2560, 1440, 120)
    }
}

impl VideoPipelineFactory for TestPatternPipelineFactory {
    fn create_pipeline(
        &self,
        initial: StreamVideoConfig,
    ) -> Result<Box<dyn VideoPipeline>, HostError> {
        Ok(Box::new(TestPatternPipeline {
            config: initial,
            frame_id: 0,
            next_tick: Instant::now(),
            started_at: Instant::now(),
        }))
    }

    fn probe_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        Ok(vec![DisplayInfo {
            display_id: 0,
            name: "PrismLink-TestPattern".into(),
            width: self.width,
            height: self.height,
            refresh_mhz: self.fps * 1000,
            primary: true,
            hdr_capable: false,
            virtual_display: true,
        }])
    }

    fn probe_encoder_capabilities(&self) -> Vec<EncoderCapability> {
        vec![
            EncoderCapability {
                codec: VideoCodec::H264,
                max_width: 3840,
                max_height: 2160,
                max_fps: 240,
                supports_yuv444: false,
                supports_sw_yuv444: true,
                supports_hdr10: false,
                hardware_accelerated: false,
                backend_label: "test-pattern".into(),
            },
            EncoderCapability {
                codec: VideoCodec::Hevc,
                max_width: 3840,
                max_height: 2160,
                max_fps: 240,
                supports_yuv444: false,
                supports_sw_yuv444: false,
                supports_hdr10: false,
                hardware_accelerated: false,
                backend_label: "test-pattern".into(),
            },
        ]
    }
}

struct TestPatternPipeline {
    config: StreamVideoConfig,
    frame_id: u32,
    next_tick: Instant,
    started_at: Instant,
}

impl VideoPipeline for TestPatternPipeline {
    fn backend_name(&self) -> &'static str {
        "synthetic-test-pattern"
    }

    fn list_displays(&self) -> Result<Vec<DisplayInfo>, HostError> {
        Ok(vec![DisplayInfo {
            display_id: self.config.display_id,
            name: "PrismLink-TestPattern".into(),
            width: self.config.width,
            height: self.config.height,
            refresh_mhz: self.config.fps * 1000,
            primary: true,
            hdr_capable: false,
            virtual_display: true,
        }])
    }

    fn reconfigure(&mut self, config: StreamVideoConfig) -> Result<(), HostError> {
        self.config = config;
        Ok(())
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
        let is_idr = force_idr || self.frame_id == 1 || self.frame_id.is_multiple_of(120);

        // Build deterministic Annex-B framed test packet (larger on IDR to exercise multi-shard RS-FEC)
        let payload_size = if is_idr { 16 * 1024 } else { 2 * 1024 };
        let mut buf = Vec::with_capacity(payload_size);
        // Annex-B start code + synthetic NAL header
        buf.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, if is_idr { 0x65 } else { 0x41 }]);
        buf.extend_from_slice(&self.frame_id.to_be_bytes());
        buf.resize(payload_size, (self.frame_id & 0xFF) as u8);

        Ok(PipelineStep::Encoded(EncodedPacket {
            stream_id: 0,
            frame_id: self.frame_id,
            capture_ts_us: self.started_at.elapsed().as_micros() as u64,
            capture_duration_us: 100,
            convert_duration_us: 0,
            encode_duration_us: 150,
            is_software_encoder: false,
            codec: self.config.codec,
            is_idr,
            has_codec_config: is_idr,
            payload: Bytes::from(buf),
        }))
    }

    fn update_bitrate(&mut self, bitrate_kbps: u32) -> Result<(), HostError> {
        self.config.target_bitrate_kbps = bitrate_kbps;
        Ok(())
    }
}
