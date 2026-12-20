//! Local zero-reencode MKV/MP4 stream recorder (`libavformat`) & lossless PNG screenshot saver.

use std::ffi::{CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use prismlink_media_common::VideoCodec;

use crate::decoder::{DecodedVideoFrame, MappedPlanesView, PixelLayout};

unsafe extern "C" {
    fn av_strerror(error: c_int, buffer: *mut c_char, size: usize) -> c_int;
    fn prismlink_rec_open(
        path: *const c_char,
        video_codec_id: c_int,
        width: c_int,
        height: c_int,
        fps: c_int,
        audio_channels: c_int,
    ) -> *mut c_void;
    fn prismlink_rec_write_video(
        opaque: *mut c_void,
        data: *const u8,
        len: usize,
        pts_us: u64,
        is_idr: c_int,
    ) -> c_int;
    fn prismlink_rec_write_audio(
        opaque: *mut c_void,
        data: *const u8,
        len: usize,
        pts_us: u64,
    ) -> c_int;
    fn prismlink_rec_close(opaque: *mut c_void) -> c_int;
}

fn mux_error(code: c_int) -> String {
    let mut buffer = [0_u8; 128];
    // SAFETY: av_strerror receives a writable buffer with the matching capacity.
    unsafe {
        av_strerror(code, buffer.as_mut_ptr().cast(), buffer.len());
    }
    let len = buffer.iter().position(|b| *b == 0).unwrap_or(buffer.len());
    format!("{} ({code})", String::from_utf8_lossy(&buffer[..len]))
}

/// Zero-reencode Matroska (`.mkv`) / MP4 (`.mp4`) stream recorder fed directly from incoming
/// reassembled bitstream frames on the decode thread (zero GPU readback, zero re-encoding CPU).
pub struct LocalStreamRecorder {
    ctx: *mut c_void,
    output_path: PathBuf,
    pending: Option<tempfile::TempPath>,
    frames_written: u64,
    awaiting_idr: bool,
}

// SAFETY: `LocalStreamRecorder` owns an exclusive `AVFormatContext` moved to a single thread or
// protected behind a `Mutex`.
unsafe impl Send for LocalStreamRecorder {}

impl LocalStreamRecorder {
    pub fn start(
        output_path: PathBuf,
        codec: VideoCodec,
        width: u32,
        height: u32,
        fps: u32,
        audio_channels: u16,
    ) -> Result<Self, String> {
        if let Some(parent) = output_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create recordings dir {}: {e}", parent.display()))?;
        }
        // Keep the extension so FFmpeg selects the right muxer. Never let avio_open
        // truncate the user's requested destination or a previous capture.
        let extension = output_path
            .extension()
            .and_then(|s| s.to_str())
            .ok_or_else(|| "missing recording extension".to_owned())?;
        let pending = tempfile::Builder::new()
            .prefix("prismlink-incomplete-")
            .suffix(&format!(".{extension}"))
            .tempfile_in(output_path.parent().unwrap_or(Path::new(".")))
            .map_err(|e| format!("{}: {e}", output_path.display()))?
            .into_temp_path();
        let path_str = pending
            .to_str()
            .ok_or_else(|| "non-UTF8 recording path".to_owned())?;
        let c_path =
            CString::new(path_str).map_err(|_| "recording path contains NUL".to_owned())?;
        let codec_id = match codec {
            VideoCodec::H264 => 0,
            VideoCodec::Hevc => 1,
            VideoCodec::Av1 => 2,
        };
        let ctx = unsafe {
            prismlink_rec_open(
                c_path.as_ptr(),
                codec_id,
                width as c_int,
                height as c_int,
                fps.max(1) as c_int,
                i32::from(audio_channels),
            )
        };
        if ctx.is_null() {
            return Err(format!(
                "libavformat failed to open recording container {}",
                output_path.display()
            ));
        }
        Ok(Self {
            ctx,
            output_path,
            pending: Some(pending),
            frames_written: 0,
            awaiting_idr: true,
        })
    }

    pub fn write_video_packet(
        &mut self,
        payload: &[u8],
        pts_us: u64,
        is_idr: bool,
    ) -> Result<(), String> {
        if self.ctx.is_null() || payload.is_empty() {
            return Ok(());
        }
        if self.awaiting_idr && !is_idr {
            return Ok(());
        }
        let rc = unsafe {
            prismlink_rec_write_video(
                self.ctx,
                payload.as_ptr(),
                payload.len(),
                pts_us,
                c_int::from(is_idr),
            )
        };
        if rc < 0 {
            return Err(mux_error(rc));
        }
        if is_idr {
            self.awaiting_idr = false;
        }
        self.frames_written += 1;
        Ok(())
    }

    pub fn write_audio_packet(&mut self, payload: &[u8], pts_us: u64) -> Result<(), String> {
        if self.ctx.is_null() || payload.is_empty() || self.awaiting_idr {
            return Ok(());
        }
        let rc =
            unsafe { prismlink_rec_write_audio(self.ctx, payload.as_ptr(), payload.len(), pts_us) };
        if rc < 0 {
            return Err(mux_error(rc));
        }
        Ok(())
    }

    fn finish(&mut self, write_error: Option<String>) -> Result<Option<SavedRecording>, String> {
        let Some(mut pending) = self.pending.take() else {
            return Ok(None);
        };
        let ctx = std::mem::replace(&mut self.ctx, std::ptr::null_mut());
        // SAFETY: taking pending transfers sole ownership of the open muxer to this call.
        let rc = unsafe { prismlink_rec_close(ctx) };
        let bytes = pending
            .metadata()
            .map_err(|e| {
                pending.disable_cleanup(true);
                format!("{e} · {}", pending.display())
            })?
            .len();
        let error = write_error.or_else(|| (rc < 0).then(|| mux_error(rc)));
        if let Some(error) = error {
            if bytes > 0 {
                pending.disable_cleanup(true);
                return Err(format!("{error} · {}", pending.display()));
            }
            return Err(error);
        }
        if self.frames_written == 0 {
            return Ok(None);
        }
        if bytes == 0 {
            return Err("0 B".into());
        }
        pending
            .persist_noclobber(&self.output_path)
            .map_err(|mut e| {
                e.path.disable_cleanup(true);
                format!("{} · {}", e.error, e.path.display())
            })?;
        Ok(Some(SavedRecording {
            path: self.output_path.clone(),
            frames: self.frames_written,
            bytes,
        }))
    }
}

impl Drop for LocalStreamRecorder {
    fn drop(&mut self) {
        if let Err(error) = self.finish(None) {
            tracing::warn!(%error, "Could not finalize local recording");
        }
    }
}

#[derive(Debug)]
pub struct SavedRecording {
    pub path: PathBuf,
    pub frames: u64,
    pub bytes: u64,
}

pub enum CaptureEvent {
    Recording(Result<Option<SavedRecording>, String>),
    Screenshot(Result<PathBuf, String>),
    ScreenshotCancelled,
}

impl CaptureEvent {
    // Closing a decoder can finalize a recording and cancel a screenshot
    // together. Preserve the recording's recovery path in the single HUD toast.
    pub fn notification(events: &[Self], zh: bool) -> Option<(String, String)> {
        match events {
            [] => None,
            [event] => {
                let (title, body) = event.message(zh);
                Some((title.to_owned(), body))
            }
            _ => {
                let title = if zh { "录制与截图" } else { "Captures" };
                let lines = events
                    .iter()
                    .map(|event| {
                        let (label, body) = event.message(zh);
                        format!("{label} · {body}")
                    })
                    .collect::<Vec<_>>();
                Some((title.to_owned(), lines.join("\n")))
            }
        }
    }

    pub fn message(&self, zh: bool) -> (&'static str, String) {
        match self {
            Self::Recording(Ok(Some(saved))) => {
                let path = saved.path.display();
                let frames = saved.frames;
                let kib = saved.bytes.div_ceil(1024);
                if zh {
                    ("录制已保存", format!("{path}（{frames} 帧，{kib} KiB）"))
                } else {
                    (
                        "Recording saved",
                        format!("{path} ({frames} frames, {kib} KiB)"),
                    )
                }
            }
            Self::Recording(Ok(None)) if zh => {
                ("未保存录制", "停止前未收到关键帧，请重新录制。".into())
            }
            Self::Recording(Ok(None)) => (
                "No recording saved",
                "Stopped before the first keyframe. Try recording again.".into(),
            ),
            Self::Recording(Err(e)) => (
                if zh {
                    "录制失败"
                } else {
                    "Recording failed"
                },
                e.clone(),
            ),
            Self::Screenshot(Ok(path)) => (
                if zh {
                    "截图已保存"
                } else {
                    "Screenshot saved"
                },
                path.display().to_string(),
            ),
            Self::Screenshot(Err(e)) => (
                if zh {
                    "截图失败"
                } else {
                    "Screenshot failed"
                },
                e.clone(),
            ),
            Self::ScreenshotCancelled if zh => ("截图已取消", "未收到可用画面，请重试。".into()),
            Self::ScreenshotCancelled => (
                "Screenshot cancelled",
                "No frame was available. Try again.".into(),
            ),
        }
    }
}

type AudioTap = crossbeam_channel::Receiver<(bytes::Bytes, u64)>;

/// Video capture timestamps are relative to the Host pipeline (possibly shared
/// with earlier clients). The Opus tap uses elapsed time on this client session.
/// Anchor both to the first usable video frame, preserving Host frame spacing.
#[derive(Default)]
struct RecordingClock {
    origin: Option<(u64, u64)>,
    last_host_us: u64,
    first_video_us: Option<u64>,
}

impl RecordingClock {
    fn video_pts(&mut self, host_us: u64, session_us: u64) -> u64 {
        self.first_video_us.get_or_insert(session_us);
        // Switching to a different shared profile can move the Host epoch in
        // either direction. Allow 250 ms of arrival jitter. A long static
        // interval advances both clocks and should not change the anchor.
        const MAX_SKEW_US: u64 = 250_000;
        let previous = self.last_host_us;
        self.last_host_us = host_us;
        if let Some((base_host, base_session)) = self.origin
            && host_us > previous
        {
            let mapped = base_session.saturating_add(host_us - base_host);
            if mapped.abs_diff(session_us) <= MAX_SKEW_US {
                return mapped;
            }
        }
        self.origin = Some((host_us, session_us));
        session_us
    }
}

struct Recording {
    writer: LocalStreamRecorder,
    clock: RecordingClock,
    session_epoch: Instant,
    audio: AudioTap,
    events: mpsc::Sender<CaptureEvent>,
}

impl Recording {
    fn write_video(
        &mut self,
        data: &[u8],
        host_us: u64,
        idr: bool,
        now: Instant,
    ) -> Result<(), String> {
        if data.is_empty() || (self.writer.awaiting_idr && !idr) {
            return Ok(());
        }
        let session_us = now
            .saturating_duration_since(self.session_epoch)
            .as_micros() as u64;
        let pts = self.clock.video_pts(host_us, session_us);
        self.writer.write_video_packet(data, pts, idr)
    }

    fn drain_audio(&mut self) -> Result<(), String> {
        // Bound work per iteration even if new audio keeps arriving.
        for (opus, pts_us) in self.audio.try_iter().take(self.audio.len()) {
            if self
                .clock
                .first_video_us
                .is_some_and(|start| pts_us >= start)
            {
                self.writer.write_audio_packet(&opus, pts_us)?;
            }
        }
        Ok(())
    }

    fn finish(mut self, error: Option<String>) {
        let result = self.writer.finish(error);
        if let Err(e) = &result {
            tracing::warn!(error = %e, "Recording failed");
        }
        let _ = self.events.send(CaptureEvent::Recording(result));
    }
}

/// Keep the audio receiver and its writer in a single slot. The render thread
/// can read the active flag without contending with FFmpeg writes.
#[derive(Default)]
pub struct RecordingSlot {
    current: Mutex<Option<Recording>>,
    active: AtomicBool,
    closed: AtomicBool,
}

impl RecordingSlot {
    pub fn start(
        &self,
        writer: LocalStreamRecorder,
        audio: AudioTap,
        session_elapsed: Duration,
        events: mpsc::Sender<CaptureEvent>,
    ) -> bool {
        let mut current = self.current.lock().unwrap();
        // The decoder can exit while the render thread opens the destination.
        if self.closed.load(Ordering::Acquire) || current.is_some() {
            let _ = events.send(CaptureEvent::Recording(Ok(None)));
            return false;
        }
        *current = Some(Recording {
            writer,
            clock: RecordingClock::default(),
            session_epoch: Instant::now() - session_elapsed,
            audio,
            events,
        });
        self.active.store(true, Ordering::Release);
        true
    }

    pub fn shutdown(&self) {
        self.closed.store(true, Ordering::Release);
        self.stop();
    }

    pub fn active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub fn write(&self, video: Option<(&[u8], u64, bool)>) {
        if self.active() {
            self.write_at(video, Instant::now());
        }
    }

    fn write_at(&self, video: Option<(&[u8], u64, bool)>, now: Instant) {
        let mut current = self.current.lock().unwrap();
        let Some(rec) = current.as_mut() else { return };
        let result = match video {
            Some((data, pts, idr)) => rec.write_video(data, pts, idr, now),
            None => Ok(()),
        }
        .and_then(|()| rec.drain_audio());
        if let Err(e) = result {
            self.active.store(false, Ordering::Release);
            let failed = current.take().unwrap();
            drop(current);
            failed.finish(Some(e));
        }
    }

    pub fn stop(&self) {
        let mut current = self.current.lock().unwrap();
        self.active.store(false, Ordering::Release);
        let recording = current.take();
        drop(current);
        if let Some(mut rec) = recording {
            let error = rec.drain_audio().err();
            rec.finish(error);
        }
    }
}

/// Default recordings/screenshots output folder (`~/Videos/PrismLink` or `~/Pictures/PrismLink`).
pub fn default_capture_path(kind: &str, ext: &str) -> PathBuf {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    let subdir = if kind == "recording" {
        "Videos"
    } else {
        "Pictures"
    };
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    home.join(subdir)
        .join("PrismLink")
        .join(format!("prismlink-{kind}-{ts}.{ext}"))
}

#[inline]
fn yuv_bt709_to_rgb8(y: f32, cb: f32, cr: f32) -> [u8; 3] {
    let y_lin = (y - 16.0) * (255.0 / 219.0);
    let u = (cb - 128.0) * (255.0 / 224.0);
    let v = (cr - 128.0) * (255.0 / 224.0);
    let r = (y_lin + 1.5748 * v).round().clamp(0.0, 255.0) as u8;
    let g = (y_lin - 0.1873 * u - 0.4681 * v).round().clamp(0.0, 255.0) as u8;
    let b = (y_lin + 1.8556 * u).round().clamp(0.0, 255.0) as u8;
    [r, g, b]
}

/// Convert 10-bit limited-range BT.2020 PQ (ST 2084) YCbCr sample to ACES-tonemapped sRGB 8-bit
/// so HDR10 PNG screenshots preserve vivid color & contrast instead of looking washed out.
#[inline]
fn yuv_p010_hdr10_to_srgb8(y16: u16, u16v: u16, v16v: u16) -> [u8; 3] {
    // P010 stores 10-bit values in MSBs (`>> 6` yields 0..=1023; limited range Y: 64..940, UV: 64..960)
    let y_norm = ((f32::from(y16 >> 6) - 64.0) / 876.0).clamp(0.0, 1.0);
    let cb_norm = ((f32::from(u16v >> 6) - 512.0) / 896.0).clamp(-0.5, 0.5);
    let cr_norm = ((f32::from(v16v >> 6) - 512.0) / 896.0).clamp(-0.5, 0.5);

    // BT.2020 NCL YCbCr -> non-linear PQ R'G'B'
    let rp = (y_norm + 1.4746 * cr_norm).clamp(0.0, 1.0);
    let gp = (y_norm - 0.164_553 * cb_norm - 0.571_353 * cr_norm).clamp(0.0, 1.0);
    let bp = (y_norm + 1.8814 * cb_norm).clamp(0.0, 1.0);

    // ST 2084 PQ EOTF -> linear cd/m² normalized to SDR reference white (~203 nits)
    let pq_to_lin = |v: f32| -> f32 {
        const M1: f32 = 0.159_301_76;
        const M2: f32 = 78.843_75;
        const C1: f32 = 0.835_937_5;
        const C2: f32 = 18.851_563;
        const C3: f32 = 18.687_5;
        let vp = v.max(0.0).powf(1.0 / M2);
        let num = (vp - C1).max(0.0);
        let den = (C2 - C3 * vp).max(1e-6);
        (num / den).powf(1.0 / M1) * (10_000.0 / 203.0)
    };
    let r2020 = pq_to_lin(rp);
    let g2020 = pq_to_lin(gp);
    let b2020 = pq_to_lin(bp);

    // Linear BT.2020 -> Linear BT.709 gamut matrix
    let r709 = (1.660_491 * r2020 - 0.587_641 * g2020 - 0.072_850 * b2020).max(0.0);
    let g709 = (-0.124_550 * r2020 + 1.132_9 * g2020 - 0.008_349 * b2020).max(0.0);
    let b709 = (-0.018_151 * r2020 - 0.100_579 * g2020 + 1.118_73 * b2020).max(0.0);

    // ACES Filmic tone-mapping + sRGB OETF
    let tonemap_srgb = |x: f32| -> u8 {
        let mapped = ((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14)).clamp(0.0, 1.0);
        let srgb = if mapped <= 0.003_130_8 {
            12.92 * mapped
        } else {
            1.055 * mapped.powf(1.0 / 2.4) - 0.055
        };
        (srgb * 255.0).round().clamp(0.0, 255.0) as u8
    };
    [tonemap_srgb(r709), tonemap_srgb(g709), tonemap_srgb(b709)]
}

/// Convert mapped multi-plane YUV (`NV12` / `P010` / `YUV420P` / `YUV444P`) to RGB24 and write a lossless PNG.
pub fn save_mapped_planes_png(
    view: &MappedPlanesView<'_>,
    output_path: &Path,
) -> Result<PathBuf, String> {
    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("create screenshot dir {}: {e}", parent.display()))?;
    }
    let w = view.width as usize;
    let h = view.height as usize;
    if w == 0 || h == 0 || w > 16384 || h > 16384 {
        return Err(format!("invalid decoded dimensions {w}x{h} for PNG export"));
    }
    let mut rgb = vec![0u8; w * h * 3];
    let p0_stride = view.plane0_stride as usize;
    let p1_stride = view.plane1_stride as usize;
    let uv_h = h.div_ceil(2);

    let min_plane_bytes = |rows: usize, stride: usize, row_bytes: usize| -> Option<usize> {
        rows.checked_sub(1)?
            .checked_mul(stride)?
            .checked_add(row_bytes)
    };

    match view.layout {
        PixelLayout::Nv12 => {
            let need0 = min_plane_bytes(h, p0_stride, w)
                .ok_or_else(|| "NV12 plane 0 size overflow".to_owned())?;
            let uv_row_bytes = w.div_ceil(2) * 2;
            let need1 = min_plane_bytes(uv_h, p1_stride, uv_row_bytes)
                .ok_or_else(|| "NV12 plane 1 size overflow".to_owned())?;
            if view.plane0.len() < need0 || view.plane1.len() < need1 {
                return Err("NV12 plane slice smaller than frame geometry".to_owned());
            }
            for row in 0..h {
                let y_off = row * p0_stride;
                let uv_off = (row / 2) * p1_stride;
                for col in 0..w {
                    let y = view.plane0[y_off + col] as f32;
                    let uvc = uv_off + (col & !1);
                    let cb = view.plane1[uvc] as f32;
                    let cr = view.plane1[uvc + 1] as f32;
                    let px = yuv_bt709_to_rgb8(y, cb, cr);
                    let dst = (row * w + col) * 3;
                    rgb[dst..dst + 3].copy_from_slice(&px);
                }
            }
        }
        PixelLayout::Yuv420p => {
            let (p2, p2_stride_u32) = view
                .plane2
                .ok_or_else(|| "YUV420P frame missing V plane".to_owned())?;
            let p2_stride = p2_stride_u32 as usize;
            let uv_row_bytes = w.div_ceil(2);
            let need0 = min_plane_bytes(h, p0_stride, w)
                .ok_or_else(|| "YUV420P plane 0 size overflow".to_owned())?;
            let need1 = min_plane_bytes(uv_h, p1_stride, uv_row_bytes)
                .ok_or_else(|| "YUV420P plane 1 size overflow".to_owned())?;
            let need2 = min_plane_bytes(uv_h, p2_stride, uv_row_bytes)
                .ok_or_else(|| "YUV420P plane 2 size overflow".to_owned())?;
            if view.plane0.len() < need0 || view.plane1.len() < need1 || p2.len() < need2 {
                return Err("YUV420P plane slice smaller than frame geometry".to_owned());
            }
            for row in 0..h {
                let y_off = row * p0_stride;
                let u_off = (row / 2) * p1_stride;
                let v_off = (row / 2) * p2_stride;
                for col in 0..w {
                    let y = view.plane0[y_off + col] as f32;
                    let cb = view.plane1[u_off + col / 2] as f32;
                    let cr = p2[v_off + col / 2] as f32;
                    let px = yuv_bt709_to_rgb8(y, cb, cr);
                    let dst = (row * w + col) * 3;
                    rgb[dst..dst + 3].copy_from_slice(&px);
                }
            }
        }
        PixelLayout::Yuv444p => {
            let (p2, p2_stride_u32) = view
                .plane2
                .ok_or_else(|| "YUV444P frame missing V plane".to_owned())?;
            let p2_stride = p2_stride_u32 as usize;
            let need0 = min_plane_bytes(h, p0_stride, w)
                .ok_or_else(|| "YUV444P plane 0 size overflow".to_owned())?;
            let need1 = min_plane_bytes(h, p1_stride, w)
                .ok_or_else(|| "YUV444P plane 1 size overflow".to_owned())?;
            let need2 = min_plane_bytes(h, p2_stride, w)
                .ok_or_else(|| "YUV444P plane 2 size overflow".to_owned())?;
            if view.plane0.len() < need0 || view.plane1.len() < need1 || p2.len() < need2 {
                return Err("YUV444P plane slice smaller than frame geometry".to_owned());
            }
            for row in 0..h {
                let y_off = row * p0_stride;
                let u_off = row * p1_stride;
                let v_off = row * p2_stride;
                for col in 0..w {
                    let y = view.plane0[y_off + col] as f32;
                    let cb = view.plane1[u_off + col] as f32;
                    let cr = p2[v_off + col] as f32;
                    let px = yuv_bt709_to_rgb8(y, cb, cr);
                    let dst = (row * w + col) * 3;
                    rgb[dst..dst + 3].copy_from_slice(&px);
                }
            }
        }
        PixelLayout::P010 => {
            let need0 = min_plane_bytes(h, p0_stride, w * 2)
                .ok_or_else(|| "P010 plane 0 size overflow".to_owned())?;
            let uv_row_bytes = w.div_ceil(2) * 4;
            let need1 = min_plane_bytes(uv_h, p1_stride, uv_row_bytes)
                .ok_or_else(|| "P010 plane 1 size overflow".to_owned())?;
            if view.plane0.len() < need0 || view.plane1.len() < need1 {
                return Err("P010 plane slice smaller than frame geometry".to_owned());
            }
            for row in 0..h {
                let y_off = row * p0_stride;
                let uv_off = (row / 2) * p1_stride;
                for col in 0..w {
                    let y_pos = y_off + col * 2;
                    let y16 = u16::from_le_bytes([view.plane0[y_pos], view.plane0[y_pos + 1]]);
                    let uv_pos = uv_off + (col & !1) * 2;
                    let u16v = u16::from_le_bytes([view.plane1[uv_pos], view.plane1[uv_pos + 1]]);
                    let v16v =
                        u16::from_le_bytes([view.plane1[uv_pos + 2], view.plane1[uv_pos + 3]]);
                    let px = yuv_p010_hdr10_to_srgb8(y16, u16v, v16v);
                    let dst = (row * w + col) * 3;
                    rgb[dst..dst + 3].copy_from_slice(&px);
                }
            }
        }
    }

    let mut file = tempfile::NamedTempFile::new_in(output_path.parent().unwrap_or(Path::new(".")))
        .map_err(|e| format!("create PNG {}: {e}", output_path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(&mut file), view.width, view.height);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc
        .write_header()
        .map_err(|e| format!("write PNG header: {e}"))?;
    writer
        .write_image_data(&rgb)
        .map_err(|e| format!("write PNG data: {e}"))?;
    writer.finish().map_err(|e| format!("finish PNG: {e}"))?;
    file.persist_noclobber(output_path)
        .map_err(|e| format!("{}: {}", output_path.display(), e.error))?;
    Ok(output_path.to_path_buf())
}

/// Owned CPU plane snapshot copied cleanly off a `DecodedVideoFrame` so expensive RGB conversion
/// and PNG zlib encoding run on a detached background worker instead of stalling decode (`M8`).
pub struct OwnedMappedPlanes {
    width: u32,
    height: u32,
    layout: PixelLayout,
    plane0: Vec<u8>,
    plane0_stride: u32,
    plane1: Vec<u8>,
    plane1_stride: u32,
    plane2: Option<(Vec<u8>, u32)>,
}

/// Snapshot decoded CPU planes (`~1–2 ms` memcpy) on the decode thread for async PNG compression.
pub fn snapshot_decoded_frame(frame: &mut DecodedVideoFrame) -> Result<OwnedMappedPlanes, String> {
    let view = frame.map_planes()?;
    Ok(OwnedMappedPlanes {
        width: view.width,
        height: view.height,
        layout: view.layout,
        plane0: view.plane0.to_vec(),
        plane0_stride: view.plane0_stride,
        plane1: view.plane1.to_vec(),
        plane1_stride: view.plane1_stride,
        plane2: view.plane2.map(|(p, s)| (p.to_vec(), s)),
    })
}

/// Encode an `OwnedMappedPlanes` snapshot to RGB24 PNG and save atomically to disk.
pub fn save_owned_planes_png(
    snap: OwnedMappedPlanes,
    output_path: &Path,
) -> Result<PathBuf, String> {
    let view = MappedPlanesView {
        width: snap.width,
        height: snap.height,
        layout: snap.layout,
        plane0: &snap.plane0,
        plane0_stride: snap.plane0_stride,
        plane1: &snap.plane1,
        plane1_stride: snap.plane1_stride,
        plane2: snap.plane2.as_ref().map(|(p, s)| (p.as_slice(), *s)),
    };
    save_mapped_planes_png(&view, output_path)
}

/// Map a `DecodedVideoFrame` to CPU planes and export it as a lossless PNG screenshot.
#[allow(dead_code)]
pub fn save_decoded_frame_png(
    frame: &mut DecodedVideoFrame,
    output_path: &Path,
) -> Result<PathBuf, String> {
    let view = frame.map_planes()?;
    save_mapped_planes_png(&view, output_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    // One black 16x16 frame encoded locally with libaom, including the sequence OBU.
    const AV1_IDR: &[u8] = &[
        0x12, 0x00, 0x0a, 0x0a, 0, 0, 0, 1, 0x9f, 0xf9, 0xb5, 0xf2, 0, 0x80, 0x32, 0x0e, 0x10, 0,
        0x90, 0, 0, 2, 0, 0, 0, 0, 0x57, 0xb6, 0xd0, 0xe9,
    ];

    fn begin(out: &Path) -> (RecordingSlot, mpsc::Receiver<CaptureEvent>) {
        let writer =
            LocalStreamRecorder::start(out.to_owned(), VideoCodec::Av1, 16, 16, 30, 2).unwrap();
        let slot = RecordingSlot::default();
        let (send, recv) = mpsc::channel();
        let (_, audio) = crossbeam_channel::bounded(1);
        assert!(slot.start(writer, audio, Duration::ZERO, send));
        (slot, recv)
    }

    #[test]
    fn host_and_session_clocks_stay_aligned_across_pipeline_restarts() {
        let mut clock = RecordingClock::default();
        // Join an existing stream one hour late. Network jitter must not change frame spacing.
        assert_eq!(clock.video_pts(3_600_000_000, 500_000), 500_000);
        assert_eq!(clock.video_pts(3_600_033_333, 545_000), 533_333);
        assert_eq!(clock.video_pts(3_630_000_000, 30_511_000), 30_500_000);
        assert_eq!(clock.video_pts(250_000, 30_555_000), 30_555_000);
        assert_eq!(clock.video_pts(280_000, 30_599_000), 30_585_000);
        assert_eq!(clock.video_pts(3_630_000_000, 30_620_000), 30_620_000);
        // After a long static period the same Host timeline still applies.
        assert_eq!(clock.video_pts(3_690_000_000, 90_680_000), 90_620_000);
        assert_eq!(clock.first_video_us, Some(500_000));
    }

    #[test]
    fn shared_host_recording_keeps_thirty_seconds_of_audio() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("shared.mkv");
        let writer =
            LocalStreamRecorder::start(out.clone(), VideoCodec::Av1, 16, 16, 30, 2).unwrap();
        let (events, results) = mpsc::channel();
        let (send, audio) = crossbeam_channel::bounded(8);
        let slot = RecordingSlot::default();
        assert!(slot.start(writer, audio, Duration::from_secs(1), events));
        let silence = bytes::Bytes::from_static(&[0xf8, 0xff, 0xfe]);
        send.send((silence.clone(), 40_000)).unwrap(); // queued before first frame
        let base = 1_000_000;
        let epoch = slot.current.lock().unwrap().as_ref().unwrap().session_epoch;
        for tick in 0..4500 {
            let us = 1_000_000 * tick / 150;
            if tick % 3 == 0 {
                send.send((silence.clone(), base + us)).unwrap();
            }
            if tick % 5 == 0 {
                // Switch at 15 s to a profile started another hour earlier.
                let host_epoch = if tick < 2250 {
                    3_601_000_000
                } else {
                    7_201_000_000
                };
                slot.write_at(
                    Some((AV1_IDR, host_epoch + us, true)),
                    epoch + Duration::from_micros(base + us),
                );
            }
        }
        slot.stop(); // must also drain the last queued Opus packet
        let CaptureEvent::Recording(Ok(Some(saved))) = results.try_recv().unwrap() else {
            panic!("recording did not finish");
        };
        assert_eq!(saved.frames, 900);
        assert_eq!(send.len(), 0);
        // Native packaging may supply only FFmpeg libraries. When the CLI is
        // available, independently demux and verify every packet timestamp.
        let probe = std::process::Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_packets",
                "-show_entries",
                "packet=stream_index,pts_time",
                "-of",
                "csv=p=0",
            ])
            .arg(out)
            .output();
        if matches!(&probe, Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
            return;
        }
        let probe = probe.unwrap();
        assert!(
            probe.status.success(),
            "{}",
            String::from_utf8_lossy(&probe.stderr)
        );
        let mut counts = [0, 0];
        let mut last = [0.0; 2];
        for line in std::str::from_utf8(&probe.stdout).unwrap().lines() {
            let (stream, pts) = line.split_once(',').unwrap();
            let i = stream.parse::<usize>().unwrap();
            let pts = pts.parse::<f64>().unwrap();
            let expected = f64::from(counts[i]) / [30.0, 50.0][i];
            assert!((pts - expected).abs() < 0.001, "{i} {pts} != {expected}");
            counts[i] += 1;
            last[i] = pts;
        }
        assert_eq!(counts, [900, 1500]);
        eprintln!("demuxed video/audio packet counts {counts:?}, last PTS {last:?}");
    }

    #[test]
    fn simultaneous_screenshot_cancellation_preserves_recording_failure() {
        let events = [
            CaptureEvent::Recording(Err("disk full · partial.mkv".into())),
            CaptureEvent::ScreenshotCancelled,
        ];
        for zh in [true, false] {
            let (_, body) = CaptureEvent::notification(&events, zh).unwrap();
            assert!(body.contains("partial.mkv"));
            assert!(body.contains(events[0].message(zh).0));
            assert!(body.contains(events[1].message(zh).0));
        }
    }

    #[test]
    fn shutdown_does_not_accept_late_recording() {
        let dir = tempfile::tempdir().unwrap();
        let slot = RecordingSlot::default();
        let (events, results) = mpsc::channel();
        let (_, audio) = crossbeam_channel::bounded(1);
        let rec = LocalStreamRecorder::start(
            dir.path().join("test.mkv"),
            VideoCodec::H264,
            16,
            16,
            30,
            0,
        )
        .unwrap();
        slot.shutdown();
        assert!(!slot.start(rec, audio, Duration::ZERO, events));
        assert!(!slot.active());
        assert!(matches!(
            results.try_recv(),
            Ok(CaptureEvent::Recording(Ok(None)))
        ));
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn recording_stopped_before_first_idr_leaves_no_empty_file() {
        let dir = tempfile::tempdir().unwrap();
        let (slot, events) = begin(&dir.path().join("test.mkv"));
        slot.write(Some((AV1_IDR, 0, false)));
        slot.stop();
        slot.stop();
        assert!(!slot.active());
        let outcome = events.try_recv().unwrap();
        assert!(matches!(outcome, CaptureEvent::Recording(Ok(None))));
        assert_eq!(outcome.message(true).0, "未保存录制");
        assert!(events.try_recv().is_err());
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
    }

    #[test]
    fn av1_first_keyframe_supplies_matroska_sequence_header() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("录制 01.mkv");
        let (slot, events) = begin(&out);
        slot.write(Some((AV1_IDR, 1000, true)));
        assert!(!out.exists());
        slot.stop();
        let event = events.try_recv().unwrap();
        assert_eq!(event.message(false).0, "Recording saved");
        let bytes = std::fs::read(out).unwrap();
        assert!(bytes.windows(5).any(|s| s == b"V_AV1"));
        assert!(bytes.windows(12).any(|s| s == &AV1_IDR[2..14]));
    }

    #[test]
    fn invalid_keyframe_stops_once_and_reports_error() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("test.mkv");
        let (slot, events) = begin(&out);
        slot.write(Some((&AV1_IDR[..2], 0, true)));
        assert!(!slot.active());
        slot.write(Some((AV1_IDR, 1, true)));
        slot.stop();
        assert_eq!(events.try_recv().unwrap().message(true).0, "录制失败");
        assert!(events.try_recv().is_err());
        assert!(!out.exists());
    }

    #[test]
    fn recording_collision_preserves_both_files_and_reports_failure() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("test.mkv");
        let (slot, events) = begin(&out);
        slot.write(Some((AV1_IDR, 0, true)));
        std::fs::write(&out, b"previous").unwrap();
        slot.stop();
        let (title, body) = events.try_recv().unwrap().message(false);
        assert_eq!(title, "Recording failed");
        let partial = dir
            .path()
            .read_dir()
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|f| f != &out)
            .unwrap();
        assert!(body.contains(partial.to_str().unwrap()));
        assert!(partial.metadata().unwrap().len() > 0);
        assert_eq!(std::fs::read(out).unwrap(), b"previous");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn buffered_disk_full_error_reaches_recorder_on_close() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("full.mkv");
        std::os::unix::fs::symlink("/dev/full", &out).unwrap();
        let path = CString::new(out.to_str().unwrap()).unwrap();
        // Exercise the C boundary directly. Normal captures always use fresh temp files.
        unsafe {
            let ctx = prismlink_rec_open(path.as_ptr(), 2, 16, 16, 30, 0);
            assert!(!ctx.is_null());
            let write = prismlink_rec_write_video(ctx, AV1_IDR.as_ptr(), AV1_IDR.len(), 0, 1);
            let close = prismlink_rec_close(ctx);
            assert!(write == -libc::ENOSPC || close == -libc::ENOSPC);
        }
    }

    #[test]
    fn zero_reencode_mkv_recorder_writes_valid_ebml_container_from_idr() {
        let out =
            std::env::temp_dir().join(format!("prismlink-rec-test-{}.mkv", std::process::id()));
        let _ = std::fs::remove_file(&out);
        {
            let mut rec =
                LocalStreamRecorder::start(out.clone(), VideoCodec::H264, 1280, 720, 60, 2)
                    .expect("open mkv recorder");
            // Non-IDR before first IDR is ignored cleanly
            rec.write_video_packet(&[0, 0, 0, 1, 0x41, 0x9A, 0x01], 1000, false)
                .unwrap();
            assert_eq!(rec.frames_written, 0);

            // Minimal Annex-B SPS + PPS + IDR slice
            let idr: &[u8] = &[
                0, 0, 0, 1, 0x67, 0x42, 0xE0, 0x1F, 0x8D, 0x68, 0x05, 0x00, 0x5B, 0xA1, 0, 0, 0, 1,
                0x68, 0xCE, 0x3C, 0x80, 0, 0, 0, 1, 0x65, 0x88, 0x84, 0x21, 0xA0,
            ];
            rec.write_video_packet(idr, 16_666, true).unwrap();
            rec.write_audio_packet(&[0xF8, 0xFF, 0xFE], 16_666).unwrap();
            rec.write_video_packet(&[0, 0, 0, 1, 0x41, 0x9A, 0x22, 0x33], 33_333, false)
                .unwrap();
            rec.write_audio_packet(&[0xF8, 0xFF, 0xFE], 36_666).unwrap();
            assert_eq!(rec.frames_written, 2);
            let saved = rec.finish(None).unwrap().unwrap();
            assert_eq!(saved.path, out);
            assert_eq!(saved.frames, 2);
            assert_eq!(saved.bytes, std::fs::metadata(&out).unwrap().len());
        }
        let bytes = std::fs::read(&out).expect("mkv file created");
        // Matroska EBML magic header `1A 45 DF A3`
        assert!(bytes.len() > 64);
        assert_eq!(&bytes[..4], &[0x1A, 0x45, 0xDF, 0xA3]);
        // Opus track codec ID must be present in MKV header
        assert!(
            bytes.windows(6).any(|w| w == b"A_OPUS"),
            "MKV recording must include A_OPUS track"
        );
        let _ = std::fs::remove_file(&out);
    }

    #[test]
    fn png_screenshot_exports_valid_png_from_decoded_frame() {
        let out =
            std::env::temp_dir().join(format!("prismlink-shot-test-{}.png", std::process::id()));
        let _ = std::fs::remove_file(&out);
        let y = vec![81u8; 256];
        let u = vec![90u8; 256];
        let v = vec![240u8; 256];
        let view = MappedPlanesView {
            width: 16,
            height: 16,
            layout: PixelLayout::Yuv444p,
            plane0: &y,
            plane0_stride: 16,
            plane1: &u,
            plane1_stride: 16,
            plane2: Some((&v, 16)),
        };
        save_mapped_planes_png(&view, &out).expect("save png");
        let bytes = std::fs::read(&out).expect("png readable");
        assert!(bytes.ends_with(b"IEND\xaeB`\x82"));
        assert!(save_mapped_planes_png(&view, &out).is_err());
        assert_eq!(std::fs::read(&out).unwrap(), bytes);
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");
        let _ = std::fs::remove_file(&out);

        // M2: P010 10-bit HDR10 PQ -> SDR ACES Filmic tone-mapped PNG export
        let out_hdr = std::env::temp_dir().join(format!(
            "prismlink-shot-p010-test-{}.png",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&out_hdr);
        // P010 stores 10-bit values in MSB (`val10 << 6`): Y=512 (mid-gray PQ), U=V=512 (neutral)
        let y16 = (512u16 << 6).to_le_bytes();
        let uv16 = (512u16 << 6).to_le_bytes();
        let mut p0 = Vec::with_capacity(16 * 16 * 2);
        for _ in 0..(16 * 16) {
            p0.extend_from_slice(&y16);
        }
        let mut p1 = Vec::with_capacity(16 * 8 * 2);
        for _ in 0..(8 * 8) {
            p1.extend_from_slice(&uv16);
            p1.extend_from_slice(&uv16);
        }
        let p010_view = MappedPlanesView {
            width: 16,
            height: 16,
            layout: PixelLayout::P010,
            plane0: &p0,
            plane0_stride: 32,
            plane1: &p1,
            plane1_stride: 32,
            plane2: None,
        };
        save_mapped_planes_png(&p010_view, &out_hdr).expect("save P010 HDR10 PNG");
        let hdr_bytes = std::fs::read(&out_hdr).expect("P010 PNG readable");
        assert_eq!(&hdr_bytes[..8], b"\x89PNG\r\n\x1a\n");
        let _ = std::fs::remove_file(&out_hdr);
    }
}
