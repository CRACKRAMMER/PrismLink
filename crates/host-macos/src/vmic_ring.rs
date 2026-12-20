use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use crate::keymap::{COREAUDIO_SHM_MAGIC, COREAUDIO_SHM_RING_FRAMES, COREAUDIO_SHM_TOTAL_BYTES};

// Allow the HAL's 250 ms lazy attach timer, including its scheduling tolerance.
const IDLE_TIMEOUT: Duration = Duration::from_millis(500);

#[repr(C)]
pub(super) struct PlVmicShmLayout {
    magic: AtomicU32,
    sample_rate: AtomicU32,
    write_idx: AtomicU32,
    // Formerly unused read_idx slot. The read-only HAL keeps its live cursor locally.
    idle_idx: AtomicU32,
    samples: [AtomicU32; COREAUDIO_SHM_RING_FRAMES],
}

const _: () = assert!(std::mem::size_of::<PlVmicShmLayout>() == COREAUDIO_SHM_TOTAL_BYTES);

pub(super) struct MicWriter<'a> {
    ring: &'a PlVmicShmLayout,
    last_write: Option<Instant>,
}

impl<'a> MicWriter<'a> {
    pub(super) fn new(ring: &'a PlVmicShmLayout) -> Self {
        let mut writer = Self {
            ring,
            last_write: None,
        };
        writer.clear();
        ring.sample_rate.store(48_000, Ordering::Relaxed);
        writer
    }

    fn clear(&mut self) {
        // A reader seeing an inactive ring must never advance past this boundary.
        // The next write can already be in progress before magic is republished.
        let end = self.ring.write_idx.load(Ordering::Relaxed);
        self.ring.idle_idx.store(end, Ordering::Release);
        self.ring.magic.store(0, Ordering::Release);
        for sample in &self.ring.samples {
            sample.store(0, Ordering::Relaxed);
        }
        self.last_write = None;
    }

    /// Called on input and receive timeouts, outside the real-time IO callback.
    pub(super) fn update(&mut self, pcm: &[f32], now: Instant) {
        if self
            .last_write
            .is_some_and(|at| now.saturating_duration_since(at) >= IDLE_TIMEOUT)
        {
            self.clear();
        }
        if pcm.is_empty() {
            return;
        }
        let mut pos = self.ring.write_idx.load(Ordering::Relaxed);
        for &sample in pcm {
            self.ring.samples[pos as usize % COREAUDIO_SHM_RING_FRAMES]
                .store(sample.to_bits(), Ordering::Relaxed);
            pos = pos.wrapping_add(1);
        }
        self.ring.write_idx.store(pos, Ordering::Release);
        if self.last_write.is_none() {
            self.ring
                .magic
                .store(COREAUDIO_SHM_MAGIC, Ordering::Release);
        }
        self.last_write = Some(now);
    }
}

impl Drop for MicWriter<'_> {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ring() -> PlVmicShmLayout {
        PlVmicShmLayout {
            magic: AtomicU32::new(0),
            sample_rate: AtomicU32::new(0),
            write_idx: AtomicU32::new(0),
            idle_idx: AtomicU32::new(0),
            samples: [const { AtomicU32::new(0) }; COREAUDIO_SHM_RING_FRAMES],
        }
    }

    #[test]
    fn short_voice_survives_lazy_attach_but_expires_before_a_late_reader() {
        let ring = ring();
        let mut writer = MicWriter::new(&ring);
        let start = Instant::now();
        writer.update(&[0.45; 480], start);
        writer.update(&[], start + Duration::from_millis(300));
        assert_eq!(ring.magic.load(Ordering::Acquire), COREAUDIO_SHM_MAGIC);
        assert_eq!(
            ring.samples[479].load(Ordering::Relaxed),
            0.45_f32.to_bits()
        );
        writer.update(&[], start + IDLE_TIMEOUT);
        assert_eq!(ring.idle_idx.load(Ordering::Acquire), 480);
        assert_eq!(ring.magic.load(Ordering::Acquire), 0);
        assert!(ring.samples.iter().all(|s| s.load(Ordering::Relaxed) == 0));
        writer.update(&[-0.3; 480], start + Duration::from_secs(1));
        assert_eq!(ring.magic.load(Ordering::Acquire), COREAUDIO_SHM_MAGIC);
        assert_eq!(ring.write_idx.load(Ordering::Acquire), 960);
        assert_eq!(ring.idle_idx.load(Ordering::Acquire), 480);
        assert_eq!(
            ring.samples[480].load(Ordering::Relaxed),
            (-0.3_f32).to_bits()
        );
        drop(writer);
        assert_eq!(ring.magic.load(Ordering::Acquire), 0);
        assert!(ring.samples.iter().all(|s| s.load(Ordering::Relaxed) == 0));
    }

    #[test]
    fn paused_writer_clears_old_samples_even_without_a_timeout_tick() {
        let ring = ring();
        ring.write_idx.store(u32::MAX - 1, Ordering::Relaxed);
        let mut writer = MicWriter::new(&ring);
        let start = Instant::now();
        writer.update(&[0.3; 4], start);
        assert_eq!(ring.write_idx.load(Ordering::Acquire), 2);
        assert_eq!(ring.samples[0].load(Ordering::Relaxed), 0.3_f32.to_bits());
        writer.update(&[0.7], start + Duration::from_secs(1));
        assert_eq!(ring.samples[0].load(Ordering::Relaxed), 0);
        assert_eq!(ring.samples[2].load(Ordering::Relaxed), 0.7_f32.to_bits());
    }
}
