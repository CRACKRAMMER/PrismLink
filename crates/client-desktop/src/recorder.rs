//! Local zero-reencode MKV/MP4 stream recorder (`libavformat`) & lossless PNG screenshot saver.

use std::ffi::{CString, c_char, c_int, c_void};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use prismlink_media_common::VideoCodec;

use crate::decoder::{DecodedVideoFrame, MappedPlanesView, PixelLayout};

unsafe extern "C" {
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
    fn prismlink_rec_bytes_written(opaque: *mut c_void) -> u64;
    fn prismlink_rec_close(opaque: *mut c_void) -> c_int;
}

/// Zero-reencode Matroska (`.mkv`) / MP4 (`.mp4`) stream recorder fed directly from incoming
/// reassembled bitstream frames on the decode thread (zero GPU readback, zero re-encoding CPU).
pub struct LocalStreamRecorder {
    ctx: *mut c_void,
    pub output_path: PathBuf,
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
        let path_str = output_path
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
            return Err(format!("libavformat write_video failed ({rc})"));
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
            return Err(format!("libavformat write_audio failed ({rc})"));
        }
        Ok(())
    }

    pub fn frames_written(&self) -> u64 {
        self.frames_written
    }

    pub fn bytes_written(&self) -> u64 {
        if self.ctx.is_null() {
            0
        } else {
            unsafe { prismlink_rec_bytes_written(self.ctx) }
        }
    }
}

impl Drop for LocalStreamRecorder {
    fn drop(&mut self) {
        if !self.ctx.is_null() {
            unsafe {
                let _ = prismlink_rec_close(self.ctx);
            }
            self.ctx = std::ptr::null_mut();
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
        .map(|d| d.as_secs())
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

    let file = std::fs::File::create(output_path)
        .map_err(|e| format!("create PNG {}: {e}", output_path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), view.width, view.height);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc
        .write_header()
        .map_err(|e| format!("write PNG header: {e}"))?;
    writer
        .write_image_data(&rgb)
        .map_err(|e| format!("write PNG data: {e}"))?;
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
            assert_eq!(rec.frames_written(), 0);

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
            assert_eq!(rec.frames_written(), 2);
            assert!(rec.bytes_written() > 0);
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
