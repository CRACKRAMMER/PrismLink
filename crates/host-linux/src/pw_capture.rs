use std::ffi::{CStr, c_char, c_int};
use std::os::fd::RawFd;
use std::ptr;
use std::time::{Duration, Instant};

use prismlink_host_core::HostError;

use crate::encoder::PlDmaBufDesc;

#[repr(C)]
struct PlPwCaptureOpaque {
    _private: [u8; 0],
}

unsafe extern "C" {
    fn pl_pw_cap_create(
        pw_fd: c_int,
        node_id: u32,
        allow_shm_fallback: c_int,
        err_buf: *mut c_char,
        err_cap: usize,
    ) -> *mut PlPwCaptureOpaque;

    fn pl_pw_cap_poll(
        cap: *mut PlPwCaptureOpaque,
        timeout_ms: c_int,
        out_desc: *mut PlDmaBufDesc,
    ) -> c_int;

    fn pl_pw_cap_release_frame(cap: *mut PlPwCaptureOpaque);

    fn pl_pw_cap_destroy(cap: *mut PlPwCaptureOpaque);
}

/// RAII PipeWire DMA-BUF capture handle (strictly synchronous, zero threads in C,
/// driven directly by `host-core`'s dedicated OS media thread).
pub struct PipeWireDmaBufCapture {
    raw: *mut PlPwCaptureOpaque,
}

/// RAII guard for one borrowed PipeWire DMA-BUF frame.
/// Automatically re-queues the buffer back to PipeWire on `Drop` without closing PipeWire's fd.
pub struct BorrowedDmaBufFrame<'a> {
    cap: &'a mut PipeWireDmaBufCapture,
    desc: PlDmaBufDesc,
}

impl BorrowedDmaBufFrame<'_> {
    pub fn desc(&self) -> &PlDmaBufDesc {
        &self.desc
    }
}

impl Drop for BorrowedDmaBufFrame<'_> {
    fn drop(&mut self) {
        unsafe { pl_pw_cap_release_frame(self.cap.raw) };
    }
}

/// Outcome of polling PipeWire capture for a video frame (lifetime-free so callers can
/// reconnect `PipeWireDmaBufCapture` on `StreamLost` / `ShmFallbackRequired` without NLL conflicts).
/// When `Frame(_)` is returned, callers MUST call `PipeWireDmaBufCapture::release_frame` (or wrap
/// it in `PipeWireDmaBufCapture::borrow_active_frame`) once finished with the descriptor.
pub enum PwPollOutcome {
    Frame(PlDmaBufDesc),
    Timeout,
    /// PipeWire stream entered `ERROR` or unexpectedly disconnected after streaming.
    StreamLost,
    /// Compositor delivered MemFd/MemPtr SHM frames while strict DMA-BUF was requested.
    ShmFallbackRequired,
}

impl PipeWireDmaBufCapture {
    /// Wrap a freshly polled descriptor into an RAII `BorrowedDmaBufFrame` that guarantees
    /// `pl_pw_cap_release_frame` runs on drop.
    pub fn borrow_frame(&mut self, desc: PlDmaBufDesc) -> BorrowedDmaBufFrame<'_> {
        BorrowedDmaBufFrame { cap: self, desc }
    }
    /// Connect to a PipeWire screencast node (`pw_fd = Some(fd)` for Portal `OpenPipeWireRemote`,
    /// or `None` for KDE P1 default PipeWire daemon).
    /// `allow_shm_fallback` MUST be `false` on real GPU hosts (strict DMA-BUF zero-copy) and is only
    /// enabled on VMs lacking hardware VA-API.
    pub fn connect(
        pw_fd: Option<RawFd>,
        node_id: u32,
        allow_shm_fallback: bool,
    ) -> Result<Self, HostError> {
        let mut err_buf = [0 as c_char; 512];
        let raw_fd = pw_fd.unwrap_or(-1);
        let raw = unsafe {
            pl_pw_cap_create(
                raw_fd,
                node_id,
                c_int::from(allow_shm_fallback),
                err_buf.as_mut_ptr(),
                err_buf.len(),
            )
        };
        if raw.is_null() {
            let msg = unsafe { CStr::from_ptr(err_buf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(HostError::Capture(format!(
                "PipeWire DMA-BUF capture init failed: {msg}"
            )));
        }
        Ok(Self { raw })
    }

    /// Synchronously poll PipeWire for the next DMA-BUF frame (returns `Timeout` on static screen,
    /// `StreamLost` on PipeWire stream disconnect/error, or `ShmFallbackRequired` if compositor
    /// delivered SHM buffers instead of DMA-BUF).
    pub fn poll_frame(&mut self, timeout: Duration) -> Result<PwPollOutcome, HostError> {
        let mut desc = PlDmaBufDesc {
            width: 0,
            height: 0,
            drm_fourcc: 0,
            num_planes: 0,
            modifier: 0,
            fds: [-1; 4],
            offsets: [0; 4],
            strides: [0; 4],
            sizes: [0; 4],
            data_type: 0,
            _pad: 0,
            cpu_ptr: ptr::null(),
            cpu_ptrs: [ptr::null(); 4],
        };
        let timeout_ms = timeout.as_millis().min(c_int::MAX as u128) as c_int;
        let rc = unsafe { pl_pw_cap_poll(self.raw, timeout_ms, &mut desc) };
        if rc == -2 {
            return Ok(PwPollOutcome::ShmFallbackRequired);
        }
        if rc == -1 {
            return Ok(PwPollOutcome::StreamLost);
        }
        if rc < 0 {
            return Err(HostError::Capture(format!(
                "pw_loop_iterate failed with status {rc}"
            )));
        }
        if rc == 0 {
            return Ok(PwPollOutcome::Timeout);
        }
        Ok(PwPollOutcome::Frame(desc))
    }

    /// Poll PipeWire up to an exact `Instant` deadline, compensating for `pw_loop_iterate`'s
    /// integer-millisecond truncation and non-frame wakeups, and performing a mandatory
    /// zero-timeout re-poll right at `deadline` so a real compositor frame always beats a
    /// synthetic CFR repeat.
    pub fn poll_frame_until(&mut self, deadline: Instant) -> Result<PwPollOutcome, HostError> {
        let mut desc = PlDmaBufDesc {
            width: 0,
            height: 0,
            drm_fourcc: 0,
            num_planes: 0,
            modifier: 0,
            fds: [-1; 4],
            offsets: [0; 4],
            strides: [0; 4],
            sizes: [0; 4],
            data_type: 0,
            _pad: 0,
            cpu_ptr: ptr::null(),
            cpu_ptrs: [ptr::null(); 4],
        };
        loop {
            let now = Instant::now();
            if now >= deadline {
                let rc = unsafe { pl_pw_cap_poll(self.raw, 0, &mut desc) };
                if rc == -2 {
                    return Ok(PwPollOutcome::ShmFallbackRequired);
                }
                if rc == -1 {
                    return Ok(PwPollOutcome::StreamLost);
                }
                if rc < 0 {
                    return Err(HostError::Capture(format!(
                        "pw_loop_iterate failed with status {rc}"
                    )));
                }
                if rc == 0 {
                    return Ok(PwPollOutcome::Timeout);
                }
                return Ok(PwPollOutcome::Frame(desc));
            }
            let rem = deadline.saturating_duration_since(now);
            if rem <= Duration::from_millis(1) {
                std::thread::sleep(rem);
                continue;
            }
            let timeout_ms = rem.as_millis().min(c_int::MAX as u128) as c_int;
            let rc = unsafe { pl_pw_cap_poll(self.raw, timeout_ms, &mut desc) };
            if rc == -2 {
                return Ok(PwPollOutcome::ShmFallbackRequired);
            }
            if rc == -1 {
                return Ok(PwPollOutcome::StreamLost);
            }
            if rc < 0 {
                return Err(HostError::Capture(format!(
                    "pw_loop_iterate failed with status {rc}"
                )));
            }
            if rc > 0 {
                return Ok(PwPollOutcome::Frame(desc));
            }
        }
    }
}

impl Drop for PipeWireDmaBufCapture {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            unsafe { pl_pw_cap_destroy(self.raw) };
            self.raw = ptr::null_mut();
        }
    }
}
