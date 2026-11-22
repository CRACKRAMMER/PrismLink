use bytes::Bytes;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AudioChannelLayout {
    Stereo20,
    Surround51,
    Surround71,
}

impl AudioChannelLayout {
    pub const fn channels(self) -> u16 {
        match self {
            Self::Stereo20 => 2,
            Self::Surround51 => 6,
            Self::Surround71 => 8,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioCaptureConfig {
    pub layout: AudioChannelLayout,
    pub sample_rate_hz: u32,
    /// Opus frame size in milliseconds (5 / 10 / 20).
    pub frame_duration_ms: u16,
    pub bitrate_kbps: u32,
}

impl Default for AudioCaptureConfig {
    fn default() -> Self {
        Self {
            layout: AudioChannelLayout::Stereo20,
            sample_rate_hz: 48_000,
            frame_duration_ms: 10,
            bitrate_kbps: 192,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VirtualMicConfig {
    pub sample_rate_hz: u32,
    pub channels: u16,
    /// 10ms or 20ms Opus uplink frame duration.
    pub frame_duration_ms: u16,
    pub device_name: String,
}

impl Default for VirtualMicConfig {
    fn default() -> Self {
        Self {
            sample_rate_hz: 48_000,
            channels: 1,
            frame_duration_ms: 10,
            device_name: "PrismLink Virtual Microphone".into(),
        }
    }
}

/// Interleaved `f32` PCM frame flowing on the dedicated OS audio thread.
#[derive(Debug, Clone)]
pub struct AudioPcmFrame {
    pub timestamp_48k: u32,
    pub sample_rate_hz: u32,
    pub channels: u16,
    pub samples: Vec<f32>,
}

/// Encoded Opus packet ready for the lightweight 8-byte audio UDP channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EncodedAudioPacket {
    pub seq: u16,
    pub timestamp_48k: u32,
    pub dtx_silence: bool,
    pub opus_payload: Bytes,
}
