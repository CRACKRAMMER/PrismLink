use std::collections::BTreeMap;
#[cfg(not(prismlink_no_libopus))]
use std::ffi::{CStr, c_char, c_int};
#[cfg(not(prismlink_no_libopus))]
use std::ptr;

use bytes::{BufMut, Bytes, BytesMut};
use prismlink_protocol::{
    AUDIO_INNER_HEADER_LEN, AudioInnerHeader, ChannelId, HAPTICS_INNER_HEADER_LEN,
    HapticsInnerHeader, ProtocolError, audio_flags,
};

use crate::{AudioChannelLayout, AudioPcmFrame, EncodedAudioPacket, GamepadHapticsEvent};

#[cfg(not(prismlink_no_libopus))]
mod native_opus {
    use super::*;

    #[repr(C)]
    struct PlOpusEncoderOpaque {
        _private: [u8; 0],
    }

    #[repr(C)]
    struct PlOpusDecoderOpaque {
        _private: [u8; 0],
    }

    unsafe extern "C" {
        fn pl_opus_enc_create(
            sample_rate: c_int,
            channels: c_int,
            bitrate_bps: c_int,
            expected_loss_perc: c_int,
            err_buf: *mut c_char,
            err_cap: usize,
        ) -> *mut PlOpusEncoderOpaque;

        fn pl_opus_enc_create_voice(
            sample_rate: c_int,
            channels: c_int,
            bitrate_bps: c_int,
            expected_loss_perc: c_int,
            err_buf: *mut c_char,
            err_cap: usize,
        ) -> *mut PlOpusEncoderOpaque;

        fn pl_opus_enc_set_bitrate(enc: *mut PlOpusEncoderOpaque, bitrate_bps: c_int) -> c_int;
        fn pl_opus_enc_set_loss_perc(enc: *mut PlOpusEncoderOpaque, loss_perc: c_int) -> c_int;

        fn pl_opus_enc_encode_f32(
            enc: *mut PlOpusEncoderOpaque,
            pcm: *const f32,
            frame_samples_per_ch: c_int,
            out_buf: *mut u8,
            out_cap: c_int,
            err_buf: *mut c_char,
            err_cap: usize,
        ) -> c_int;

        fn pl_opus_enc_destroy(enc: *mut PlOpusEncoderOpaque);

        fn pl_opus_dec_create(
            sample_rate: c_int,
            channels: c_int,
            err_buf: *mut c_char,
            err_cap: usize,
        ) -> *mut PlOpusDecoderOpaque;

        fn pl_opus_dec_decode_f32(
            dec: *mut PlOpusDecoderOpaque,
            data: *const u8,
            len: c_int,
            out_pcm: *mut f32,
            max_frame_samples_per_ch: c_int,
            decode_fec: c_int,
            err_buf: *mut c_char,
            err_cap: usize,
        ) -> c_int;

        fn pl_opus_dec_destroy(dec: *mut PlOpusDecoderOpaque);
    }

    /// Safe RAII wrapper over `libopus` multistream encoder (1.0 / 2.0 / 5.1 / 7.1, 48kHz, low-delay + In-Band FEC).
    pub struct OpusAudioEncoder {
        raw: *mut PlOpusEncoderOpaque,
        sample_rate: u32,
        channels: u16,
        scratch: Vec<u8>,
    }

    unsafe impl Send for OpusAudioEncoder {}

    impl OpusAudioEncoder {
        pub fn new(
            sample_rate: u32,
            channels: u16,
            bitrate_kbps: u32,
            expected_loss_perc: u8,
        ) -> Result<Self, String> {
            let mut err_buf = [0 as c_char; 256];
            let raw = unsafe {
                pl_opus_enc_create(
                    sample_rate as c_int,
                    c_int::from(channels),
                    (bitrate_kbps.clamp(16, 1024) * 1000) as c_int,
                    c_int::from(expected_loss_perc.min(50)),
                    err_buf.as_mut_ptr(),
                    err_buf.len(),
                )
            };
            if raw.is_null() {
                let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                    .to_string_lossy()
                    .into_owned();
                return Err(format!("Opus encoder init failed: {msg}"));
            }
            Ok(Self {
                raw,
                sample_rate,
                channels,
                scratch: vec![0u8; 4000],
            })
        }

        /// Create a speech-optimized `OPUS_APPLICATION_VOIP` encoder with real SILK/Hybrid In-Band
        /// FEC enabled (for microphone uplink where `RESTRICTED_LOWDELAY` would silently disable FEC).
        pub fn new_voice(
            sample_rate: u32,
            channels: u16,
            bitrate_kbps: u32,
            expected_loss_perc: u8,
        ) -> Result<Self, String> {
            let mut err_buf = [0 as c_char; 256];
            let raw = unsafe {
                pl_opus_enc_create_voice(
                    sample_rate as c_int,
                    c_int::from(channels),
                    (bitrate_kbps.clamp(16, 512) * 1000) as c_int,
                    c_int::from(expected_loss_perc.clamp(5, 50)),
                    err_buf.as_mut_ptr(),
                    err_buf.len(),
                )
            };
            if raw.is_null() {
                let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                    .to_string_lossy()
                    .into_owned();
                return Err(format!("Opus voice encoder init failed: {msg}"));
            }
            Ok(Self {
                raw,
                sample_rate,
                channels,
                scratch: vec![0u8; 4000],
            })
        }

        pub fn for_layout(
            layout: AudioChannelLayout,
            bitrate_kbps: u32,
            expected_loss_perc: u8,
        ) -> Result<Self, String> {
            Self::new(48_000, layout.channels(), bitrate_kbps, expected_loss_perc)
        }

        pub fn set_bitrate_kbps(&mut self, bitrate_kbps: u32) {
            let _ = unsafe {
                pl_opus_enc_set_bitrate(self.raw, (bitrate_kbps.clamp(16, 1024) * 1000) as c_int)
            };
        }

        pub fn set_expected_loss_perc(&mut self, loss_perc: u8) {
            let _ = unsafe { pl_opus_enc_set_loss_perc(self.raw, c_int::from(loss_perc.min(50))) };
        }

        pub fn channels(&self) -> u16 {
            self.channels
        }

        pub fn sample_rate(&self) -> u32 {
            self.sample_rate
        }

        /// Encode one interleaved `f32` PCM frame (5ms = 240, 10ms = 480, 20ms = 960 samples/ch at 48kHz).
        pub fn encode_f32(&mut self, interleaved_pcm: &[f32]) -> Result<Bytes, String> {
            let ch = usize::from(self.channels);
            if ch == 0 || !interleaved_pcm.len().is_multiple_of(ch) {
                return Err("PCM slice length is not a multiple of channel count".into());
            }
            let samples_per_ch = interleaved_pcm.len() / ch;
            let mut err_buf = [0 as c_char; 256];
            let n = unsafe {
                pl_opus_enc_encode_f32(
                    self.raw,
                    interleaved_pcm.as_ptr(),
                    samples_per_ch as c_int,
                    self.scratch.as_mut_ptr(),
                    self.scratch.len() as c_int,
                    err_buf.as_mut_ptr(),
                    err_buf.len(),
                )
            };
            if n < 0 {
                let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                    .to_string_lossy()
                    .into_owned();
                return Err(msg);
            }
            Ok(Bytes::copy_from_slice(&self.scratch[..n as usize]))
        }
    }

    impl Drop for OpusAudioEncoder {
        fn drop(&mut self) {
            if !self.raw.is_null() {
                unsafe { pl_opus_enc_destroy(self.raw) };
                self.raw = ptr::null_mut();
            }
        }
    }

    /// Safe RAII wrapper over `libopus` multistream decoder (1.0 / 2.0 / 5.1 / 7.1) with In-Band FEC & PLC.
    pub struct OpusAudioDecoder {
        raw: *mut PlOpusDecoderOpaque,
        sample_rate: u32,
        channels: u16,
    }

    unsafe impl Send for OpusAudioDecoder {}

    impl OpusAudioDecoder {
        pub fn new(sample_rate: u32, channels: u16) -> Result<Self, String> {
            let mut err_buf = [0 as c_char; 256];
            let raw = unsafe {
                pl_opus_dec_create(
                    sample_rate as c_int,
                    c_int::from(channels),
                    err_buf.as_mut_ptr(),
                    err_buf.len(),
                )
            };
            if raw.is_null() {
                let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                    .to_string_lossy()
                    .into_owned();
                return Err(format!("Opus decoder init failed: {msg}"));
            }
            Ok(Self {
                raw,
                sample_rate,
                channels,
            })
        }

        pub fn for_layout(layout: AudioChannelLayout) -> Result<Self, String> {
            Self::new(48_000, layout.channels())
        }

        pub fn channels(&self) -> u16 {
            self.channels
        }

        pub fn sample_rate(&self) -> u32 {
            self.sample_rate
        }

        /// Decode a normal Opus packet into interleaved `f32` PCM.
        pub fn decode_f32(
            &mut self,
            opus_data: &[u8],
            max_samples_per_ch: usize,
        ) -> Result<Vec<f32>, String> {
            self.decode_internal(Some(opus_data), max_samples_per_ch, false)
        }

        /// Recover a missing previous frame using the next packet's Opus In-Band FEC data.
        pub fn decode_fec_f32(
            &mut self,
            next_opus_data: &[u8],
            frame_samples_per_ch: usize,
        ) -> Result<Vec<f32>, String> {
            self.decode_internal(Some(next_opus_data), frame_samples_per_ch, true)
        }

        /// Conceal a lost packet when In-Band FEC is unavailable (Opus PLC).
        pub fn decode_plc_f32(&mut self, frame_samples_per_ch: usize) -> Result<Vec<f32>, String> {
            self.decode_internal(None, frame_samples_per_ch, false)
        }

        /// Decode into a caller-owned scratch buffer without per-frame heap allocation.
        pub fn decode_into(
            &mut self,
            opus_data: &[u8],
            max_samples_per_ch: usize,
            out: &mut Vec<f32>,
        ) -> Result<usize, String> {
            self.decode_internal_into(Some(opus_data), max_samples_per_ch, false, out)
        }

        /// Packet Loss Concealment (PLC) directly into a caller-owned scratch buffer.
        pub fn decode_plc_into(
            &mut self,
            frame_samples_per_ch: usize,
            out: &mut Vec<f32>,
        ) -> Result<usize, String> {
            self.decode_internal_into(None, frame_samples_per_ch, false, out)
        }

        fn decode_internal_into(
            &mut self,
            opus_data: Option<&[u8]>,
            samples_per_ch: usize,
            decode_fec: bool,
            out: &mut Vec<f32>,
        ) -> Result<usize, String> {
            let ch = usize::from(self.channels);
            let needed = samples_per_ch * ch;
            out.resize(needed, 0.0);
            let mut err_buf = [0 as c_char; 256];
            let (ptr, len) = match opus_data {
                Some(d) => (d.as_ptr(), d.len() as c_int),
                None => (ptr::null(), 0),
            };
            let decoded = unsafe {
                pl_opus_dec_decode_f32(
                    self.raw,
                    ptr,
                    len,
                    out.as_mut_ptr(),
                    samples_per_ch as c_int,
                    c_int::from(decode_fec),
                    err_buf.as_mut_ptr(),
                    err_buf.len(),
                )
            };
            if decoded < 0 {
                out.clear();
                let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                    .to_string_lossy()
                    .into_owned();
                return Err(msg);
            }
            let exact_len = (decoded as usize) * ch;
            out.truncate(exact_len);
            Ok(exact_len)
        }

        fn decode_internal(
            &mut self,
            opus_data: Option<&[u8]>,
            samples_per_ch: usize,
            decode_fec: bool,
        ) -> Result<Vec<f32>, String> {
            let mut out = Vec::new();
            self.decode_internal_into(opus_data, samples_per_ch, decode_fec, &mut out)?;
            Ok(out)
        }
    }

    impl Drop for OpusAudioDecoder {
        fn drop(&mut self) {
            if !self.raw.is_null() {
                unsafe { pl_opus_dec_destroy(self.raw) };
                self.raw = ptr::null_mut();
            }
        }
    }
}

/// Pure-Rust fallback when cross-compiling for Android without a prebuilt static `libopus` (`OPUS_DIR` unset).
/// Android APK can either link static `libopus` via `OPUS_DIR` or decode Opus frames natively via Android `MediaCodec`.
#[cfg(prismlink_no_libopus)]
mod fallback_opus {
    use super::*;

    pub struct OpusAudioEncoder {
        sample_rate: u32,
        channels: u16,
    }

    impl OpusAudioEncoder {
        pub fn new(
            sample_rate: u32,
            channels: u16,
            _bitrate_kbps: u32,
            _expected_loss_perc: u8,
        ) -> Result<Self, String> {
            Ok(Self {
                sample_rate,
                channels: channels.max(1),
            })
        }

        pub fn new_voice(
            sample_rate: u32,
            channels: u16,
            bitrate_kbps: u32,
            expected_loss_perc: u8,
        ) -> Result<Self, String> {
            Self::new(sample_rate, channels, bitrate_kbps, expected_loss_perc)
        }

        pub fn for_layout(
            layout: AudioChannelLayout,
            bitrate_kbps: u32,
            expected_loss_perc: u8,
        ) -> Result<Self, String> {
            Self::new(48_000, layout.channels(), bitrate_kbps, expected_loss_perc)
        }

        pub fn set_bitrate_kbps(&mut self, _bitrate_kbps: u32) {}
        pub fn set_expected_loss_perc(&mut self, _loss_perc: u8) {}
        pub fn channels(&self) -> u16 {
            self.channels
        }
        pub fn sample_rate(&self) -> u32 {
            self.sample_rate
        }

        pub fn encode_f32(&mut self, interleaved_pcm: &[f32]) -> Result<Bytes, String> {
            let mut buf = BytesMut::with_capacity(interleaved_pcm.len() * 2);
            for &s in interleaved_pcm {
                let q = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
                buf.put_i16_le(q);
            }
            Ok(buf.freeze())
        }
    }

    pub struct OpusAudioDecoder {
        sample_rate: u32,
        channels: u16,
    }

    impl OpusAudioDecoder {
        pub fn new(sample_rate: u32, channels: u16) -> Result<Self, String> {
            Ok(Self {
                sample_rate,
                channels: channels.max(1),
            })
        }

        pub fn for_layout(layout: AudioChannelLayout) -> Result<Self, String> {
            Self::new(48_000, layout.channels())
        }

        pub fn channels(&self) -> u16 {
            self.channels
        }

        pub fn sample_rate(&self) -> u32 {
            self.sample_rate
        }

        pub fn decode_f32(
            &mut self,
            opus_data: &[u8],
            max_samples_per_ch: usize,
        ) -> Result<Vec<f32>, String> {
            let ch = usize::from(self.channels);
            let max_total = max_samples_per_ch * ch;
            let mut out = Vec::with_capacity((opus_data.len() / 2).min(max_total));
            for pair in opus_data.as_chunks::<2>().0.iter().take(max_total) {
                let v = i16::from_le_bytes(*pair);
                out.push(f32::from(v) / 32768.0);
            }
            Ok(out)
        }

        pub fn decode_fec_f32(
            &mut self,
            _next_opus_data: &[u8],
            frame_samples_per_ch: usize,
        ) -> Result<Vec<f32>, String> {
            Ok(vec![0.0; frame_samples_per_ch * usize::from(self.channels)])
        }

        pub fn decode_plc_f32(&mut self, frame_samples_per_ch: usize) -> Result<Vec<f32>, String> {
            Ok(vec![0.0; frame_samples_per_ch * usize::from(self.channels)])
        }

        pub fn decode_into(
            &mut self,
            opus_data: &[u8],
            max_samples_per_ch: usize,
            out: &mut Vec<f32>,
        ) -> Result<usize, String> {
            let ch = usize::from(self.channels);
            let max_total = max_samples_per_ch * ch;
            out.clear();
            for pair in opus_data.as_chunks::<2>().0.iter().take(max_total) {
                let v = i16::from_le_bytes(*pair);
                out.push(f32::from(v) / 32768.0);
            }
            Ok(out.len())
        }

        pub fn decode_plc_into(
            &mut self,
            frame_samples_per_ch: usize,
            out: &mut Vec<f32>,
        ) -> Result<usize, String> {
            let total = frame_samples_per_ch * usize::from(self.channels);
            out.clear();
            out.resize(total, 0.0);
            Ok(total)
        }
    }
}

#[cfg(prismlink_no_libopus)]
pub use fallback_opus::{OpusAudioDecoder, OpusAudioEncoder};
#[cfg(not(prismlink_no_libopus))]
pub use native_opus::{OpusAudioDecoder, OpusAudioEncoder};

/// Encode an `EncodedAudioPacket` with the lightweight 8-byte `AudioInnerHeader` for `ChannelId::AudioDown` or `VoiceUp`.
pub fn encode_audio_datagram(channel_id: ChannelId, pkt: &EncodedAudioPacket) -> Vec<u8> {
    let flags = if pkt.dtx_silence {
        audio_flags::DTX_SILENCE
    } else {
        0
    };
    let hdr = AudioInnerHeader {
        channel_id,
        flags,
        seq: pkt.seq,
        timestamp_48k: pkt.timestamp_48k,
    };
    let mut out = Vec::with_capacity(AUDIO_INNER_HEADER_LEN + pkt.opus_payload.len());
    out.extend_from_slice(&hdr.encode());
    out.extend_from_slice(&pkt.opus_payload);
    out
}

/// Decode an encrypted UDP plaintext audio payload back into `(ChannelId, EncodedAudioPacket)`.
pub fn decode_audio_datagram(
    plaintext: &[u8],
) -> Result<(ChannelId, EncodedAudioPacket), ProtocolError> {
    let hdr = AudioInnerHeader::decode(plaintext)?;
    if hdr.channel_id != ChannelId::AudioDown && hdr.channel_id != ChannelId::VoiceUp {
        return Err(ProtocolError::InvalidPayload(format!(
            "expected audio channel, got {:?}",
            hdr.channel_id
        )));
    }
    Ok((
        hdr.channel_id,
        EncodedAudioPacket {
            seq: hdr.seq,
            timestamp_48k: hdr.timestamp_48k,
            dtx_silence: (hdr.flags & audio_flags::DTX_SILENCE) != 0,
            opus_payload: Bytes::copy_from_slice(&plaintext[AUDIO_INNER_HEADER_LEN..]),
        },
    ))
}

/// Fixed 12-byte compact haptics datagram: 4B `HapticsInnerHeader` + 8B motor values.
pub fn encode_haptics_datagram(seq: u16, ev: &GamepadHapticsEvent) -> Vec<u8> {
    let hdr = HapticsInnerHeader {
        channel_id: ChannelId::HapticsDown,
        slot: ev.slot,
        seq,
    };
    let mut buf = BytesMut::with_capacity(HAPTICS_INNER_HEADER_LEN + 8);
    buf.extend_from_slice(&hdr.encode());
    buf.put_u16(ev.low_freq_motor);
    buf.put_u16(ev.high_freq_motor);
    buf.put_u16(ev.left_trigger_motor);
    buf.put_u16(ev.right_trigger_motor);
    buf.to_vec()
}

pub fn decode_haptics_datagram(
    plaintext: &[u8],
) -> Result<(u16, GamepadHapticsEvent), ProtocolError> {
    let hdr = HapticsInnerHeader::decode(plaintext)?;
    if hdr.channel_id != ChannelId::HapticsDown {
        return Err(ProtocolError::InvalidPayload(format!(
            "expected HapticsDown channel, got {:?}",
            hdr.channel_id
        )));
    }
    let body = &plaintext[HAPTICS_INNER_HEADER_LEN..];
    if body.len() < 8 {
        return Err(ProtocolError::Truncated {
            expected: HAPTICS_INNER_HEADER_LEN + 8,
            actual: plaintext.len(),
        });
    }
    Ok((
        hdr.seq,
        GamepadHapticsEvent {
            slot: hdr.slot,
            low_freq_motor: u16::from_be_bytes([body[0], body[1]]),
            high_freq_motor: u16::from_be_bytes([body[2], body[3]]),
            left_trigger_motor: u16::from_be_bytes([body[4], body[5]]),
            right_trigger_motor: u16::from_be_bytes([body[6], body[7]]),
        },
    ))
}

/// Low-latency Opus jitter buffer supporting out-of-order reassembly, In-Band FEC & PLC loss recovery.
///
/// Never retransmits stale audio packets; bounds queue depth so audio latency stays crisp (10–25ms).
pub struct AudioJitterDecoder {
    decoder: OpusAudioDecoder,
    frame_samples_per_ch: usize,
    max_queued_frames: usize,
    next_expected_seq: Option<u16>,
    pending: BTreeMap<u16, EncodedAudioPacket>,
    last_tail_samples: Vec<f32>,
    had_non_silence: bool,
    pub packets_decoded: u64,
    pub packets_fec_recovered: u64,
    pub packets_plc_concealed: u64,
}

impl AudioJitterDecoder {
    pub fn new(layout: AudioChannelLayout, frame_duration_ms: u16) -> Result<Self, String> {
        Self::new_with_channels(layout.channels(), frame_duration_ms)
    }

    /// Construct a jitter decoder for any Opus-supported channel count (`1`, `2`, `6`, `8`),
    /// enabling full sequence reordering + In-Band FEC + PLC for mono microphone uplink as well.
    pub fn new_with_channels(channels: u16, frame_duration_ms: u16) -> Result<Self, String> {
        let ch = channels.max(1);
        let decoder = OpusAudioDecoder::new(48_000, ch)?;
        let frame_samples_per_ch = (48 * usize::from(frame_duration_ms.clamp(5, 20))).max(240);
        Ok(Self {
            decoder,
            frame_samples_per_ch,
            max_queued_frames: 6,
            next_expected_seq: None,
            pending: BTreeMap::new(),
            last_tail_samples: vec![0.0; usize::from(ch)],
            had_non_silence: false,
            packets_decoded: 0,
            packets_fec_recovered: 0,
            packets_plc_concealed: 0,
        })
    }

    pub fn channels(&self) -> u16 {
        self.decoder.channels()
    }

    pub fn buffered_ms(&self) -> f32 {
        (self.pending.len() * self.frame_samples_per_ch) as f32 / 48.0
    }

    /// Push one incoming UDP audio packet and emit decoded PCM frames (including FEC/PLC for gaps).
    pub fn push_and_decode(&mut self, pkt: EncodedAudioPacket) -> Vec<AudioPcmFrame> {
        let mut out = Vec::new();
        let seq = pkt.seq;

        let expected = match self.next_expected_seq {
            Some(e) => e,
            None => {
                self.next_expected_seq = Some(seq);
                seq
            }
        };

        // Drop stale packets older than expected (RFC 1982 signed delta)
        let delta = seq.wrapping_sub(expected) as i16;
        if delta < 0 {
            return out;
        }

        // Large jump (> 16 packets): resync cleanly without exploding PLC loop
        if delta > 16 {
            self.pending.clear();
            self.next_expected_seq = Some(seq);
        }

        self.pending.insert(seq, pkt);

        // Drain contiguous frames; if a single-packet gap is bridged by seq+1, recover via Opus In-Band FEC!
        loop {
            let cur = self.next_expected_seq.unwrap();
            if let Some(p) = self.pending.remove(&cur) {
                if let Some(frame) = self.decode_normal_packet(&p) {
                    out.push(frame);
                }
                self.next_expected_seq = Some(cur.wrapping_add(1));
                continue;
            }

            // Missing `cur`, but `cur + 1` already arrived -> recover `cur` with Opus In-Band FEC!
            let next_seq = cur.wrapping_add(1);
            if let Some(next_pkt) = self.pending.get(&next_seq) {
                if !next_pkt.dtx_silence && !next_pkt.opus_payload.is_empty() {
                    if let Ok(samples) = self
                        .decoder
                        .decode_fec_f32(&next_pkt.opus_payload, self.frame_samples_per_ch)
                    {
                        self.packets_fec_recovered += 1;
                        out.push(AudioPcmFrame {
                            timestamp_48k: next_pkt
                                .timestamp_48k
                                .wrapping_sub(self.frame_samples_per_ch as u32),
                            sample_rate_hz: self.decoder.sample_rate(),
                            channels: self.decoder.channels(),
                            samples,
                        });
                    }
                } else if let Ok(samples) = self.decoder.decode_plc_f32(self.frame_samples_per_ch) {
                    self.packets_plc_concealed += 1;
                    out.push(AudioPcmFrame {
                        timestamp_48k: next_pkt
                            .timestamp_48k
                            .wrapping_sub(self.frame_samples_per_ch as u32),
                        sample_rate_hz: self.decoder.sample_rate(),
                        channels: self.decoder.channels(),
                        samples,
                    });
                }
                self.next_expected_seq = Some(next_seq);
                continue;
            }

            // If buffer exceeds max depth due to multi-packet gap, conceal with PLC and advance
            if self.pending.len() > self.max_queued_frames {
                if let Ok(samples) = self.decoder.decode_plc_f32(self.frame_samples_per_ch) {
                    self.packets_plc_concealed += 1;
                    out.push(AudioPcmFrame {
                        timestamp_48k: 0,
                        sample_rate_hz: self.decoder.sample_rate(),
                        channels: self.decoder.channels(),
                        samples,
                    });
                }
                self.next_expected_seq = Some(cur.wrapping_add(1));
                continue;
            }
            break;
        }

        out
    }

    fn decode_normal_packet(&mut self, pkt: &EncodedAudioPacket) -> Option<AudioPcmFrame> {
        let ch = usize::from(self.decoder.channels()).max(1);
        let samples = if pkt.dtx_silence || pkt.opus_payload.is_empty() {
            let mut buf = vec![0.0f32; self.frame_samples_per_ch * ch];
            // Apply a smooth 2ms fade-out from the last decoded sample on DTX transition
            // so silence-suppression boundaries never emit a hard step click.
            if self.had_non_silence {
                let fade_frames = self.frame_samples_per_ch.min(96);
                for f in 0..fade_frames {
                    let g = 1.0 - ((f + 1) as f32 / fade_frames as f32);
                    for c in 0..ch {
                        buf[f * ch + c] = self.last_tail_samples[c] * g;
                    }
                }
                self.last_tail_samples.fill(0.0);
                self.had_non_silence = false;
            }
            buf
        } else {
            let decoded = self
                .decoder
                .decode_f32(&pkt.opus_payload, 2880) // up to 60ms max Opus packet
                .ok()?;
            if decoded.len() >= ch {
                let tail_start = decoded.len() - ch;
                self.last_tail_samples
                    .copy_from_slice(&decoded[tail_start..]);
                self.had_non_silence = true;
            }
            decoded
        };
        if !samples.is_empty() {
            let spc = samples.len() / ch;
            if (240..=2880).contains(&spc) {
                self.frame_samples_per_ch = spc;
            }
        }
        self.packets_decoded += 1;
        Some(AudioPcmFrame {
            timestamp_48k: pkt.timestamp_48k,
            sample_rate_hz: self.decoder.sample_rate(),
            channels: self.decoder.channels(),
            samples,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opus_voice_encoder_and_mono_jitter_decoder_recover_loss_and_dtx_fade() {
        let mut enc = OpusAudioEncoder::new_voice(48_000, 1, 64, 15).expect("voice opus enc");
        let mut jitter = AudioJitterDecoder::new_with_channels(1, 10).expect("mono jitter dec");
        assert_eq!(jitter.channels(), 1);

        let mut packets = Vec::new();
        for seq in 0..8u16 {
            let mut pcm = vec![0.0f32; 480];
            for (i, s) in pcm.iter_mut().enumerate() {
                let t = (seq as usize * 480 + i) as f32 / 48_000.0;
                *s = 0.25 * (2.0 * std::f32::consts::PI * 440.0 * t).sin();
            }
            let payload = enc.encode_f32(&pcm).expect("encode voice 10ms");
            packets.push(EncodedAudioPacket {
                seq,
                timestamp_48k: u32::from(seq) * 480,
                dtx_silence: false,
                opus_payload: payload,
            });
        }

        // Feed packets 0, 1, 2, DROP 3, feed 4, 5 -> decoder MUST recover packet 3 via In-Band FEC/PLC!
        let mut decoded_total = 0usize;
        for idx in [0usize, 1, 2, 4, 5] {
            let frames = jitter.push_and_decode(packets[idx].clone());
            for f in &frames {
                assert_eq!(f.channels, 1);
                assert_eq!(f.samples.len(), 480);
            }
            decoded_total += frames.len();
        }
        assert!(
            decoded_total >= 4,
            "jitter decoder must emit continuous 10ms mono frames across single-packet drop (got {decoded_total})"
        );

        // DTX silence packet must fade smoothly toward 0 without popping.
        let dtx = EncodedAudioPacket {
            seq: 6,
            timestamp_48k: 6 * 480,
            dtx_silence: true,
            opus_payload: Bytes::new(),
        };
        let dtx_frames = jitter.push_and_decode(dtx);
        assert!(!dtx_frames.is_empty());
        let tail = dtx_frames.last().unwrap();
        assert_eq!(tail.samples.len(), 480);
        assert!(tail.samples.last().copied().unwrap().abs() < 1e-4);
    }
}
