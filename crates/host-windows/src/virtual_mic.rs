use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// Use the device interface name, never the user-editable endpoint label or a vendor substring.
pub(super) fn supported_interface(name: &str) -> bool {
    let name = name.trim();
    let name = name
        .split_once("- ")
        .filter(|(prefix, _)| !prefix.is_empty() && prefix.bytes().all(|b| b.is_ascii_digit()))
        .map_or(name, |(_, rest)| rest);
    ["VB-Audio Virtual Cable", "Steam Streaming Microphone"]
        .iter()
        .any(|driver| name.eq_ignore_ascii_case(driver))
}

const PREROLL: Duration = Duration::from_millis(30);

/// Holds complete interleaved frames. A short utterance must not wait for the next speaker.
pub(super) struct VoiceBuffer {
    samples: VecDeque<f32>,
    channels: usize,
    target: usize,
    high_water: usize,
    waiting_since: Option<Instant>,
    last_push: Option<Instant>,
}

impl VoiceBuffer {
    pub(super) fn new(rate: u32, channels: u16) -> Self {
        let channels = usize::from(channels);
        let high_water = rate as usize * 80 / 1000 * channels;
        Self {
            samples: VecDeque::with_capacity(high_water),
            channels,
            target: rate as usize * 30 / 1000 * channels,
            high_water,
            waiting_since: None,
            last_push: None,
        }
    }

    pub(super) fn push(&mut self, samples: &[f32], now: Instant) {
        let complete = samples.len() / self.channels * self.channels;
        if complete == 0 {
            return;
        }
        if self.samples.is_empty()
            && self
                .last_push
                .is_none_or(|t| now.saturating_duration_since(t) >= PREROLL)
        {
            self.waiting_since = Some(now);
        }
        self.last_push = Some(now);
        self.samples.extend(&samples[..complete]);
        if self.samples.len() > self.high_water {
            self.samples.drain(..self.samples.len() - self.target);
        }
        if self.samples.len() >= self.target {
            self.waiting_since = None;
        }
    }

    pub(super) fn ready_frames(&mut self, now: Instant) -> u32 {
        if self
            .waiting_since
            .is_some_and(|t| now.saturating_duration_since(t) < PREROLL)
        {
            return 0;
        }
        self.waiting_since = None;
        (self.samples.len() / self.channels) as u32
    }

    pub(super) fn read(&mut self, out: &mut [f32]) {
        let count = out.len();
        for (dst, sample) in out.iter_mut().zip(self.samples.drain(..count)) {
            *dst = sample;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_recognized_virtual_mic_interfaces_are_selected() {
        for name in [
            "VB-Audio Virtual Cable",
            "2- VB-Audio Virtual Cable",
            "steam streaming microphone",
        ] {
            assert!(supported_interface(name), "{name}");
        }
        for name in [
            "",
            "Speakers",
            "CABLE Input",
            "CABLE Input (VB-Audio Virtual Cable)",
            "Microphone (Steam Streaming Microphone)",
            "VB-Audio VoiceMeeter VAIO",
            "Steam Streaming Speakers",
            "Steam Streaming Microphone Monitor",
            "Monitor- VB-Audio Virtual Cable",
            "VB-Audio Virtual Cable (loopback)",
        ] {
            assert!(!supported_interface(name), "{name}");
        }
    }

    #[test]
    fn short_utterance_drains_and_next_burst_gets_its_own_deadline() {
        let now = Instant::now();
        let mut buffer = VoiceBuffer::new(48_000, 1);
        buffer.push(&[0.4; 480], now);
        assert_eq!(buffer.ready_frames(now + Duration::from_millis(29)), 0);
        assert_eq!(buffer.ready_frames(now + PREROLL), 480);
        let mut out = [0.0; 480];
        buffer.read(&mut out);
        assert_eq!(out, [0.4; 480]);
        let later = now + Duration::from_secs(1);
        assert_eq!(buffer.ready_frames(later), 0);
        buffer.push(&[0.7; 480], later);
        assert_eq!(buffer.ready_frames(later), 0);
        assert_eq!(buffer.ready_frames(later + PREROLL), 480);
        buffer.read(&mut out);
        assert_eq!(out, [0.7; 480]);
    }

    #[test]
    fn normal_ten_ms_cadence_only_primes_once() {
        let now = Instant::now();
        let mut buffer = VoiceBuffer::new(48_000, 1);
        for n in 0..100 {
            let t = now + Duration::from_millis(n * 10);
            buffer.push(&[0.1; 480], t);
            let frames = buffer.ready_frames(t);
            assert_eq!(
                frames,
                match n {
                    0 | 1 => 0,
                    2 => 1440,
                    _ => 480,
                }
            );
            buffer.read(&mut vec![0.0; frames as usize]);
        }
    }

    #[test]
    fn overflow_drops_old_frames_and_partial_reads_keep_stereo_alignment() {
        let now = Instant::now();
        let mut buffer = VoiceBuffer::new(48_000, 2);
        buffer.push(&[0.2; 7_680], now);
        buffer.push(&[0.3, -0.3].repeat(1_440), now);
        assert_eq!(buffer.ready_frames(now), 1_440);
        let mut left = [0.0; 32];
        buffer.read(&mut left);
        assert_eq!(left, [0.3, -0.3].repeat(16).as_slice());
        assert_eq!(buffer.ready_frames(now), 1_424);
    }
}
