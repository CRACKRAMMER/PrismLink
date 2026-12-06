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
    /// Optional OS audio sink/device name preferred by Host settings (`None` = system default).
    #[serde(default)]
    pub preferred_device: Option<String>,
}

impl Default for AudioCaptureConfig {
    fn default() -> Self {
        Self {
            layout: AudioChannelLayout::Stereo20,
            sample_rate_hz: 48_000,
            frame_duration_ms: 10,
            bitrate_kbps: 192,
            preferred_device: None,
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

/// Remix interleaved `f32` PCM frames from `src_ch` channels to `dst_ch` channels.
///
/// Prevents silent audio drops when an OS capture backend (e.g., Windows WASAPI mix format or
/// macOS ScreenCaptureKit) delivers a different channel count than the negotiated Opus encoder.
/// Implements ITU-R BS.775 downmixing for 5.1/7.1 -> 2.0/1.0 and clean upmixing for 1.0/2.0 -> 5.1/7.1.
pub fn remix_interleaved_f32(src: &[f32], src_ch: usize, dst_ch: usize) -> Vec<f32> {
    if src.is_empty() || src_ch == 0 || dst_ch == 0 {
        return Vec::new();
    }
    if src_ch == dst_ch {
        return src.to_vec();
    }
    let frames = src.len() / src_ch;
    let mut out = vec![0.0f32; frames * dst_ch];
    const INV_SQRT2: f32 = std::f32::consts::FRAC_1_SQRT_2;

    match (src_ch, dst_ch) {
        (1, 2) => {
            for (&s, dst) in src.iter().zip(out.as_chunks_mut::<2>().0.iter_mut()) {
                dst[0] = s;
                dst[1] = s;
            }
        }
        (2, 1) => {
            for (s, dst) in src.as_chunks::<2>().0.iter().zip(out.iter_mut()) {
                *dst = 0.5 * (s[0] + s[1]);
            }
        }
        (1, 6 | 8) => {
            for (&s, dst) in src.iter().zip(out.chunks_exact_mut(dst_ch)) {
                dst[0] = s;
                dst[1] = s;
                dst[2] = s * INV_SQRT2;
            }
        }
        (2, 6 | 8) => {
            for (s, dst) in src
                .as_chunks::<2>()
                .0
                .iter()
                .zip(out.chunks_exact_mut(dst_ch))
            {
                dst[0] = s[0];
                dst[1] = s[1];
            }
        }
        (6, 2) => {
            // Standard 5.1 channel order: FL, FR, FC, LFE, BL, BR
            for (s, dst) in src
                .as_chunks::<6>()
                .0
                .iter()
                .zip(out.as_chunks_mut::<2>().0.iter_mut())
            {
                let (fl, fr, fc, bl, br) = (s[0], s[1], s[2], s[4], s[5]);
                dst[0] = (fl + fc * INV_SQRT2 + bl * INV_SQRT2).clamp(-1.0, 1.0);
                dst[1] = (fr + fc * INV_SQRT2 + br * INV_SQRT2).clamp(-1.0, 1.0);
            }
        }
        (8, 2) => {
            // Standard 7.1 channel order: FL, FR, FC, LFE, BL, BR, SL, SR
            for (s, dst) in src
                .as_chunks::<8>()
                .0
                .iter()
                .zip(out.as_chunks_mut::<2>().0.iter_mut())
            {
                let (fl, fr, fc, bl, br, sl, sr) = (s[0], s[1], s[2], s[4], s[5], s[6], s[7]);
                dst[0] = (fl + fc * INV_SQRT2 + (bl + sl) * 0.5).clamp(-1.0, 1.0);
                dst[1] = (fr + fc * INV_SQRT2 + (br + sr) * 0.5).clamp(-1.0, 1.0);
            }
        }
        (6, 8) => {
            for (s, dst) in src
                .as_chunks::<6>()
                .0
                .iter()
                .zip(out.as_chunks_mut::<8>().0.iter_mut())
            {
                dst[..6].copy_from_slice(s);
            }
        }
        (8, 6) => {
            for (s, dst) in src
                .as_chunks::<8>()
                .0
                .iter()
                .zip(out.as_chunks_mut::<6>().0.iter_mut())
            {
                dst[0] = s[0];
                dst[1] = s[1];
                dst[2] = s[2];
                dst[3] = s[3];
                dst[4] = (s[4] + s[6] * INV_SQRT2).clamp(-1.0, 1.0);
                dst[5] = (s[5] + s[7] * INV_SQRT2).clamp(-1.0, 1.0);
            }
        }
        (_, 1) => {
            let scale = 1.0 / src_ch as f32;
            for (s, dst) in src.chunks_exact(src_ch).zip(out.iter_mut()) {
                let sum: f32 = s.iter().copied().sum();
                *dst = (sum * scale).clamp(-1.0, 1.0);
            }
        }
        (_, 2) => {
            for (s, dst) in src
                .chunks_exact(src_ch)
                .zip(out.as_chunks_mut::<2>().0.iter_mut())
            {
                dst[0] = s[0];
                dst[1] = if src_ch > 1 { s[1] } else { s[0] };
            }
        }
        _ => {
            let copy_n = src_ch.min(dst_ch);
            for f in 0..frames {
                let s = f * src_ch;
                let d = f * dst_ch;
                out[d..d + copy_n].copy_from_slice(&src[s..s + copy_n]);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remix_interleaved_f32_handles_mono_stereo_51_and_71() {
        assert_eq!(
            remix_interleaved_f32(&[0.5, -0.25], 1, 2),
            vec![0.5, 0.5, -0.25, -0.25]
        );
        assert_eq!(remix_interleaved_f32(&[0.4, 0.6], 2, 1), vec![0.5]);
        let up51 = remix_interleaved_f32(&[0.8, -0.4], 2, 6);
        assert_eq!(up51, vec![0.8, -0.4, 0.0, 0.0, 0.0, 0.0]);
        // 5.1 -> 2.0 downmix folds FC + BL/BR into FL/FR
        let down20 = remix_interleaved_f32(&[0.2, 0.1, 0.4, 0.9, 0.2, 0.3], 6, 2);
        assert_eq!(down20.len(), 2);
        assert!(down20[0] > 0.4 && down20[0] <= 1.0);
        assert!(down20[1] > 0.4 && down20[1] <= 1.0);
        // 7.1 -> 2.0 downmix never drops frames or exceeds [-1, 1]
        let down71 = remix_interleaved_f32(&[0.5, 0.5, 0.5, 0.0, 0.4, 0.4, 0.4, 0.4], 8, 2);
        assert_eq!(down71.len(), 2);
        assert!(down71[0] <= 1.0 && down71[1] <= 1.0);
        assert!(remix_interleaved_f32(&[], 2, 6).is_empty());
    }
}
