//! Non-blocking Unix `socketpair` PCM audio receiver for Android Host (`CAPTURE_AUDIO_OUTPUT`).
//!
//! Engineering invariants (RFC Decision 4/5):
//! 1. 48 kHz stereo PCM aligned to 10ms (480 samples/ch) or 20ms (960 samples/ch) frames for Opus/AEC3.
//! 2. Non-blocking drop-old backpressure: NEVER blocks `AudioRecord` thread in the privileged daemon.
//! 3. Instant release on session close or EOF/EPIPE to prevent background battery drain.
//! 4. Graceful fault isolation: init or runtime audio failure degrades cleanly to video+input-only.

use std::collections::VecDeque;
#[cfg(unix)]
use std::io;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use prismlink_host_core::{AudioBackend, AudioStreamHandle, HostError, VirtualMicStatus};
use prismlink_media_common::{AudioCaptureConfig, AudioPcmFrame, VirtualMicConfig};

pub const ANDROID_AUDIO_SAMPLE_RATE_HZ: u32 = 48_000;
pub const ANDROID_AUDIO_CHANNELS: u16 = 2;
/// 10 ms at 48 kHz = 480 samples per channel (960 stereo f32 samples = 3840 bytes).
pub const ANDROID_AUDIO_FRAME_SAMPLES_10MS: usize = 480;
/// 20 ms at 48 kHz = 960 samples per channel (1920 stereo f32 samples = 7680 bytes).
pub const ANDROID_AUDIO_FRAME_SAMPLES_20MS: usize = 960;
/// Maximum queued frames before drop-old backpressure discards stale audio.
pub const MAX_QUEUED_AUDIO_FRAMES: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioFrameDuration {
    Ms10,
    Ms20,
}

impl AudioFrameDuration {
    pub const fn samples_per_channel(self) -> usize {
        match self {
            Self::Ms10 => ANDROID_AUDIO_FRAME_SAMPLES_10MS,
            Self::Ms20 => ANDROID_AUDIO_FRAME_SAMPLES_20MS,
        }
    }

    pub const fn interleaved_f32_len(self) -> usize {
        self.samples_per_channel() * ANDROID_AUDIO_CHANNELS as usize
    }

    pub const fn frame_bytes_f32_le(self) -> usize {
        self.interleaved_f32_len() * 4
    }
}

/// Thread-safe bounded drop-old PCM ring receiving 48 kHz stereo frames from the privileged daemon's
/// `socketpair`, with explicit graceful-degradation status if `AudioRecord` fails or hits EOF/EPIPE.
pub struct SocketpairAudioReceiver {
    duration: AudioFrameDuration,
    queue: Mutex<VecDeque<AudioPcmFrame>>,
    ready: Condvar,
    degraded: AtomicBool,
    degraded_reason: Mutex<Option<String>>,
    stopped: AtomicBool,
    dropped_old_frames: AtomicU64,
    received_frames: AtomicU64,
}

impl SocketpairAudioReceiver {
    pub fn new(duration: AudioFrameDuration) -> Self {
        Self {
            duration,
            queue: Mutex::new(VecDeque::with_capacity(MAX_QUEUED_AUDIO_FRAMES)),
            ready: Condvar::new(),
            degraded: AtomicBool::new(false),
            degraded_reason: Mutex::new(None),
            stopped: AtomicBool::new(false),
            dropped_old_frames: AtomicU64::new(0),
            received_frames: AtomicU64::new(0),
        }
    }

    pub fn frame_duration(&self) -> AudioFrameDuration {
        self.duration
    }

    pub fn is_degraded(&self) -> bool {
        self.degraded.load(Ordering::Acquire)
    }

    pub fn degraded_reason(&self) -> Option<String> {
        self.degraded_reason.lock().unwrap().clone()
    }

    pub fn dropped_old_frames(&self) -> u64 {
        self.dropped_old_frames.load(Ordering::Acquire)
    }

    pub fn received_frames(&self) -> u64 {
        self.received_frames.load(Ordering::Acquire)
    }

    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Acquire)
    }

    /// Mark audio as gracefully degraded (video + input continue uninterrupted!).
    pub fn mark_degraded(&self, reason: impl Into<String>) {
        self.degraded.store(true, Ordering::Release);
        *self.degraded_reason.lock().unwrap() = Some(reason.into());
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Release);
        self.queue.lock().unwrap().clear();
        self.ready.notify_all();
    }

    /// Re-arm the receiver for a fresh remote session after a previous session stopped.
    pub fn reset_for_new_session(&self) {
        self.queue.lock().unwrap().clear();
        self.degraded.store(false, Ordering::Release);
        *self.degraded_reason.lock().unwrap() = None;
        self.stopped.store(false, Ordering::Release);
        self.ready.notify_all();
    }

    /// Push one raw little-endian f32 stereo PCM frame using non-blocking drop-old backpressure.
    pub fn push_pcm_f32_le(&self, raw_le_bytes: &[u8], timestamp_48k: u32) -> Result<(), String> {
        if self.stopped.load(Ordering::Acquire) {
            return Err("audio receiver stopped".into());
        }
        let expected_bytes = self.duration.frame_bytes_f32_le();
        if raw_le_bytes.len() != expected_bytes {
            return Err(format!(
                "invalid PCM frame length {}: expected {expected_bytes} bytes ({:?} 48kHz stereo f32)",
                raw_le_bytes.len(),
                self.duration
            ));
        }
        let samples: Vec<f32> = raw_le_bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|chunk| f32::from_le_bytes(*chunk))
            .collect();

        let frame = AudioPcmFrame {
            timestamp_48k,
            sample_rate_hz: ANDROID_AUDIO_SAMPLE_RATE_HZ,
            channels: ANDROID_AUDIO_CHANNELS,
            samples,
        };

        let mut q = self.queue.lock().unwrap();
        while q.len() >= MAX_QUEUED_AUDIO_FRAMES {
            q.pop_front();
            self.dropped_old_frames.fetch_add(1, Ordering::Relaxed);
        }
        q.push_back(frame);
        self.received_frames.fetch_add(1, Ordering::Relaxed);
        self.ready.notify_one();
        Ok(())
    }

    /// Pop the next queued 48 kHz PCM frame for Opus encoding.
    pub fn pop_frame(&self) -> Option<AudioPcmFrame> {
        self.queue.lock().unwrap().pop_front()
    }

    /// Wait up to `timeout` for the next PCM frame, returning `None` on timeout or stop.
    ///
    /// Always blocks on the condvar up to `timeout` when empty (including while `stopped == true`),
    /// so caller pump loops never spin at 100% CPU when video stops before audio or audio is degraded.
    pub fn pop_frame_timeout(&self, timeout: Duration) -> Option<AudioPcmFrame> {
        let mut q = self.queue.lock().unwrap();
        if let Some(frame) = q.pop_front() {
            return Some(frame);
        }
        let (mut q, _) = self.ready.wait_timeout(q, timeout).unwrap();
        q.pop_front()
    }

    /// Drain a Unix `socketpair` read FD on a dedicated background task until EOF/EPIPE or `stop()`.
    /// Any I/O error marks audio gracefully degraded rather than terminating the remote session.
    #[cfg(unix)]
    pub fn spawn_unix_fd_reader(
        self: &Arc<Self>,
        read_fd: std::os::fd::OwnedFd,
    ) -> tokio::task::JoinHandle<()> {
        use std::os::fd::AsRawFd;

        let receiver = Arc::clone(self);
        let frame_bytes = self.duration.frame_bytes_f32_le();
        tokio::task::spawn_blocking(move || {
            let fd = read_fd.as_raw_fd();
            // Ensure O_NONBLOCK so teardown wakes cleanly without deadlocking
            unsafe {
                let flags = libc::fcntl(fd, libc::F_GETFL);
                if flags >= 0 {
                    let _ = libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
                }
            }
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            let mut accum = Vec::with_capacity(frame_bytes * 2);
            let mut scratch = vec![0u8; frame_bytes];
            let mut ts_48k = 0u32;
            let frame_step_48k = receiver.duration.samples_per_channel() as u32;

            while !receiver.is_stopped() {
                let mut pfd = libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                let prc = unsafe { libc::poll(&mut pfd, 1, 50) };
                if prc == 0 {
                    continue;
                }
                if prc < 0 {
                    let err = io::Error::last_os_error();
                    if err.kind() == io::ErrorKind::Interrupted {
                        continue;
                    }
                    receiver.mark_degraded(format!("audio socketpair poll failed: {err}"));
                    break;
                }
                if (pfd.revents & (libc::POLLERR | libc::POLLNVAL)) != 0 {
                    receiver.mark_degraded("audio socketpair error; degraded to video+input-only");
                    break;
                }
                let n = unsafe {
                    libc::read(
                        fd,
                        scratch.as_mut_ptr().cast::<libc::c_void>(),
                        scratch.len(),
                    )
                };
                if n == 0 {
                    // Clean EOF from privileged daemon -> immediately end audio capture loop
                    if !receiver.is_stopped() {
                        receiver.mark_degraded(
                            "privileged audio socketpair reached EOF; continuing without audio",
                        );
                    }
                    break;
                }
                if n < 0 {
                    let err = io::Error::last_os_error();
                    if matches!(
                        err.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                    ) {
                        continue;
                    }
                    receiver.mark_degraded(format!(
                        "audio socketpair read error ({err}); degraded to video+input-only"
                    ));
                    break;
                }
                // On Linux/Android we use SOCK_SEQPACKET so every packet preserves exact frame boundaries
                // with zero partial-write PCM alignment corruption.
                #[cfg(any(target_os = "linux", target_os = "android"))]
                {
                    if n as usize == frame_bytes {
                        let _ = receiver.push_pcm_f32_le(&scratch[..frame_bytes], ts_48k);
                        ts_48k = ts_48k.wrapping_add(frame_step_48k);
                    }
                }
                #[cfg(not(any(target_os = "linux", target_os = "android")))]
                {
                    accum.extend_from_slice(&scratch[..n as usize]);
                    while accum.len() >= frame_bytes {
                        let frame_slice: Vec<u8> = accum.drain(..frame_bytes).collect();
                        let _ = receiver.push_pcm_f32_le(&frame_slice, ts_48k);
                        ts_48k = ts_48k.wrapping_add(frame_step_48k);
                    }
                }
            }
            drop(read_fd);
        })
    }
}

/// Create a non-blocking `AF_UNIX` socketpair (`(read_end, write_end)`).
/// Uses `SOCK_SEQPACKET` on Linux/Android for atomic all-or-nothing PCM frame delivery
/// (zero partial-write alignment corruption) and portable `SOCK_STREAM + fcntl` on Darwin/BSD.
#[cfg(unix)]
pub fn create_nonblocking_audio_socketpair()
-> Result<(std::os::fd::OwnedFd, std::os::fd::OwnedFd), io::Error> {
    use std::os::fd::FromRawFd;

    let mut fds = [-1i32; 2];
    #[cfg(any(target_os = "linux", target_os = "android"))]
    let rc = unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_SEQPACKET | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            0,
            fds.as_mut_ptr(),
        )
    };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let rc = unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_STREAM, 0, fds.as_mut_ptr()) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }
    let read_fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(fds[0]) };
    let write_fd = unsafe { std::os::fd::OwnedFd::from_raw_fd(fds[1]) };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    {
        for raw in [fds[0], fds[1]] {
            unsafe {
                let flags = libc::fcntl(raw, libc::F_GETFL);
                if flags >= 0 {
                    let _ = libc::fcntl(raw, libc::F_SETFL, flags | libc::O_NONBLOCK);
                }
                let fd_flags = libc::fcntl(raw, libc::F_GETFD);
                if fd_flags >= 0 {
                    let _ = libc::fcntl(raw, libc::F_SETFD, fd_flags | libc::FD_CLOEXEC);
                }
            }
        }
    }
    Ok((read_fd, write_fd))
}

struct SocketpairAudioStreamHandle {
    stop_flag: Arc<AtomicBool>,
    receiver: Arc<SocketpairAudioReceiver>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl Drop for SocketpairAudioStreamHandle {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        self.receiver.ready.notify_all();
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl AudioStreamHandle for SocketpairAudioStreamHandle {
    fn stop(self: Box<Self>) {
        drop(self);
    }
}

/// `host-core::AudioBackend` backed by Android's non-blocking `socketpair` PCM receiver.
///
/// Fault-isolated: if privileged `CAPTURE_AUDIO_OUTPUT` fails or degrades on a device, this
/// stream stays quietly idle without ever terminating the active video/input remote session.
pub struct SocketpairAudioBackend {
    receiver: Arc<SocketpairAudioReceiver>,
}

impl SocketpairAudioBackend {
    pub fn new(receiver: Arc<SocketpairAudioReceiver>) -> Self {
        Self { receiver }
    }
}

impl AudioBackend for SocketpairAudioBackend {
    fn start_system_capture(
        &self,
        _config: AudioCaptureConfig,
        pcm_tx: crossbeam_channel::Sender<AudioPcmFrame>,
    ) -> Result<Box<dyn AudioStreamHandle>, HostError> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);
        let receiver = Arc::clone(&self.receiver);
        let join = std::thread::Builder::new()
            .name("prismlink-android-audio-pump".into())
            .spawn(move || {
                while !stop_bg.load(Ordering::Acquire) {
                    if let Some(frame) = receiver.pop_frame_timeout(Duration::from_millis(25))
                        && matches!(
                            pcm_tx.try_send(frame),
                            Err(crossbeam_channel::TrySendError::Disconnected(_))
                        )
                    {
                        break;
                    }
                }
            })
            .map_err(|e| HostError::Audio(format!("failed to spawn Android audio pump: {e}")))?;

        Ok(Box::new(SocketpairAudioStreamHandle {
            stop_flag,
            receiver: Arc::clone(&self.receiver),
            join: Some(join),
        }))
    }

    fn start_virtual_mic(
        &self,
        _config: VirtualMicConfig,
        _pcm_rx: crossbeam_channel::Receiver<AudioPcmFrame>,
    ) -> Result<Box<dyn AudioStreamHandle>, HostError> {
        Err(HostError::Unsupported(
            "virtual microphone injection is not supported on Android Host".into(),
        ))
    }

    fn check_virtual_mic_readiness(&self) -> VirtualMicStatus {
        VirtualMicStatus::MissingDriver {
            guidance: "Android Host streams system audio out; uplink virtual mic is desktop-only."
                .into(),
        }
    }
}
