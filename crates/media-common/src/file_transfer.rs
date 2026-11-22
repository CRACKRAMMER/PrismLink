use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

/// Strictly sized inside `[16 KB, 32 KB]` (24 KB) to prevent kernel TCP send-buffer bloat
/// from delaying `P0` control signaling and discrete input frames.
pub const FILE_TRANSFER_CHUNK_BYTES: usize = 24 * 1024;

/// Strictly validate a single-segment safe basename for incoming file transfers (Guardrail #2).
/// Rejects path traversal (`..`), path separators (`/` and `\`), drive prefixes (`:`),
/// control characters, NUL bytes, leading dots, and empty filenames.
pub fn sanitize_transfer_filename(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty filename".to_owned());
    }
    if trimmed.contains('\0') {
        return Err("filename contains NUL byte".to_owned());
    }
    if trimmed.contains('/') || trimmed.contains('\\') || trimmed.contains("..") {
        return Err(format!("path separator or traversal rejected: {raw:?}"));
    }
    if trimmed.starts_with('.') {
        return Err(format!("hidden/dotfile name rejected: {raw:?}"));
    }

    let cleaned: String = trimmed
        .chars()
        .filter(|&c| !c.is_control() && !matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        .collect();
    let cleaned = cleaned.trim().to_owned();
    if cleaned.is_empty()
        || cleaned == "."
        || cleaned == ".."
        || cleaned.contains("..")
        || cleaned.len() > 200
    {
        return Err(format!("invalid sanitized filename: {raw:?}"));
    }
    Ok(cleaned)
}

/// Allocate a non-clobbering target path inside `save_dir`: never overwrites an existing file,
/// appending ` (1)`, ` (2)`, ... before the extension if needed.
pub fn allocate_non_clobbering_path(save_dir: &Path, safe_filename: &str) -> PathBuf {
    let candidate = save_dir.join(safe_filename);
    if !candidate.exists() {
        return candidate;
    }
    let stem = Path::new(safe_filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(safe_filename);
    let ext = Path::new(safe_filename)
        .extension()
        .and_then(|s| s.to_str());

    for n in 1u32..10_000 {
        let numbered = match ext {
            Some(e) if !e.is_empty() => format!("{stem} ({n}).{e}"),
            _ => format!("{stem} ({n})"),
        };
        let p = save_dir.join(numbered);
        if !p.exists() {
            return p;
        }
    }
    save_dir.join(format!(
        "{stem}_{}.bin",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ))
}

/// Compute streaming SHA-256 digest of a file on disk without loading the whole file into RAM.
pub fn sha256_file(path: &Path) -> io::Result<[u8; 32]> {
    let mut f = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = io::Read::read(&mut f, &mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    Ok(out)
}

/// Safe incoming file receiver writing to a `.part` temporary file, verifying incremental SHA-256,
/// atomically renaming on completion, and automatically removing unfinalized `.part` on drop/error.
pub struct IncomingFileReceiver {
    transfer_id: u64,
    save_dir: PathBuf,
    safe_name: String,
    part_path: PathBuf,
    file: Option<File>,
    expected_bytes: u64,
    received_bytes: u64,
    expected_sha256: [u8; 32],
    hasher: Sha256,
    finalized: bool,
}

impl IncomingFileReceiver {
    pub fn create(
        transfer_id: u64,
        save_dir: &Path,
        raw_filename: &str,
        expected_bytes: u64,
        expected_sha256: [u8; 32],
        max_bytes: u64,
    ) -> Result<Self, String> {
        if expected_bytes > max_bytes {
            return Err(format!(
                "file size {} bytes exceeds limit {} bytes",
                expected_bytes, max_bytes
            ));
        }
        let safe_name = sanitize_transfer_filename(raw_filename)?;
        std::fs::create_dir_all(save_dir)
            .map_err(|e| format!("create save_dir {}: {e}", save_dir.display()))?;
        let canon_dir = std::fs::canonicalize(save_dir)
            .map_err(|e| format!("canonicalize save_dir {}: {e}", save_dir.display()))?;

        let part_name = format!(".prismlink-{transfer_id}-{}.part", std::process::id());
        let part_path = canon_dir.join(part_name);
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&part_path)
            .map_err(|e| format!("open part file {}: {e}", part_path.display()))?;

        Ok(Self {
            transfer_id,
            save_dir: canon_dir,
            safe_name,
            part_path,
            file: Some(file),
            expected_bytes,
            received_bytes: 0,
            expected_sha256,
            hasher: Sha256::new(),
            finalized: false,
        })
    }

    pub fn transfer_id(&self) -> u64 {
        self.transfer_id
    }

    pub fn received_bytes(&self) -> u64 {
        self.received_bytes
    }

    pub fn expected_bytes(&self) -> u64 {
        self.expected_bytes
    }

    pub fn write_chunk(&mut self, offset: u64, data: &[u8]) -> Result<(), String> {
        if offset != self.received_bytes {
            return Err(format!(
                "out-of-order chunk offset {offset} (expected {})",
                self.received_bytes
            ));
        }
        if self.received_bytes.saturating_add(data.len() as u64) > self.expected_bytes {
            return Err("incoming file chunk exceeds declared total_bytes".to_owned());
        }
        let f = self
            .file
            .as_mut()
            .ok_or_else(|| "file handle closed".to_owned())?;
        f.write_all(data)
            .map_err(|e| format!("write part chunk: {e}"))?;
        self.hasher.update(data);
        self.received_bytes += data.len() as u64;
        Ok(())
    }

    /// Flush, verify SHA-256 integrity, and atomically rename `.part` to a non-clobbering final path.
    pub fn finish(mut self) -> Result<PathBuf, String> {
        if self.received_bytes != self.expected_bytes {
            return Err(format!(
                "incomplete transfer: received {} of {} bytes",
                self.received_bytes, self.expected_bytes
            ));
        }
        if let Some(mut f) = self.file.take() {
            f.flush().map_err(|e| format!("flush part file: {e}"))?;
            let _ = f.sync_data();
        }
        let actual = self.hasher.clone().finalize();
        if actual.as_slice() != self.expected_sha256.as_slice() {
            return Err("SHA-256 integrity mismatch; discarded temporary file".to_owned());
        }
        let final_path = allocate_non_clobbering_path(&self.save_dir, &self.safe_name);
        if !final_path.starts_with(&self.save_dir) {
            return Err("refused path escaping save_dir".to_owned());
        }
        std::fs::rename(&self.part_path, &final_path)
            .map_err(|e| format!("atomic rename to {}: {e}", final_path.display()))?;
        self.finalized = true;
        Ok(final_path)
    }
}

impl Drop for IncomingFileReceiver {
    fn drop(&mut self) {
        self.file.take();
        if !self.finalized {
            let _ = std::fs::remove_file(&self.part_path);
        }
    }
}

/// Smooth token-bucket rate pacer for low-priority `FileTransfer` chunks (5–100 MB/s).
#[derive(Debug, Clone)]
pub struct FileRatePacer {
    bytes_per_sec: f64,
    next_allowed: Instant,
}

impl FileRatePacer {
    pub fn new_mb_per_sec(mb_per_sec: u32) -> Self {
        let clamped = mb_per_sec.clamp(1, 200) as f64;
        Self {
            bytes_per_sec: clamped * 1_000_000.0,
            next_allowed: Instant::now(),
        }
    }

    /// Compute how long the sender should sleep before transmitting a chunk of `chunk_bytes`.
    pub fn reserve(&mut self, chunk_bytes: usize, now: Instant) -> Duration {
        let base = if self.next_allowed > now {
            self.next_allowed
        } else {
            now
        };
        let wait = base.saturating_duration_since(now);
        let chunk_dur = Duration::from_secs_f64((chunk_bytes as f64) / self.bytes_per_sec);
        self.next_allowed = base + chunk_dur;
        wait
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filename_sanitizer_blocks_traversal_and_non_clobbering_renames() {
        assert!(sanitize_transfer_filename("../../etc/passwd").is_err());
        assert!(sanitize_transfer_filename(r"C:\Users\alice\report.pdf").is_err());
        assert!(sanitize_transfer_filename("sub/dir.txt").is_err());
        assert!(sanitize_transfer_filename("..").is_err());
        assert!(sanitize_transfer_filename(".hidden").is_err());
        assert!(sanitize_transfer_filename("   ").is_err());
        assert!(sanitize_transfer_filename("bad\0name.txt").is_err());
        assert_eq!(
            sanitize_transfer_filename("报告 2026.pdf").unwrap(),
            "报告 2026.pdf"
        );

        let dir = std::env::temp_dir().join(format!("prismlink-ft-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let payload = vec![0xABu8; 64 * 1024 + 317];
        let digest = crate::sha256_bytes(&payload);

        // Traversal attempt MUST be rejected outright
        assert!(
            IncomingFileReceiver::create(
                0,
                &dir,
                "../../evil/demo.bin",
                payload.len() as u64,
                digest,
                10 * 1024 * 1024,
            )
            .is_err()
        );

        // First safe transfer saves as `demo.bin`
        let mut r1 = IncomingFileReceiver::create(
            1,
            &dir,
            "demo.bin",
            payload.len() as u64,
            digest,
            10 * 1024 * 1024,
        )
        .unwrap();
        let mut off = 0usize;
        while off < payload.len() {
            let end = (off + FILE_TRANSFER_CHUNK_BYTES).min(payload.len());
            r1.write_chunk(off as u64, &payload[off..end]).unwrap();
            off = end;
        }
        let saved1 = r1.finish().unwrap();
        assert_eq!(saved1.file_name().unwrap(), "demo.bin");
        assert_eq!(sha256_file(&saved1).unwrap(), digest);

        // Second transfer with identical name MUST NOT clobber `demo.bin` -> `demo (1).bin`
        let mut r2 = IncomingFileReceiver::create(
            2,
            &dir,
            "demo.bin",
            payload.len() as u64,
            digest,
            10 * 1024 * 1024,
        )
        .unwrap();
        r2.write_chunk(0, &payload).unwrap();
        let saved2 = r2.finish().unwrap();
        assert_eq!(saved2.file_name().unwrap(), "demo (1).bin");
        assert_eq!(sha256_file(&saved2).unwrap(), digest);

        // Bad SHA-256 fails and removes `.part` on drop
        let mut bad_digest = digest;
        bad_digest[0] ^= 0xFF;
        let mut r3 = IncomingFileReceiver::create(
            3,
            &dir,
            "corrupt.bin",
            payload.len() as u64,
            bad_digest,
            10 * 1024 * 1024,
        )
        .unwrap();
        r3.write_chunk(0, &payload).unwrap();
        let part_path = r3.part_path.clone();
        assert!(r3.finish().is_err());
        assert!(!part_path.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rate_pacer_throttles_smoothly_for_24kb_chunks() {
        let mut pacer = FileRatePacer::new_mb_per_sec(10); // 10 MB/s -> 24 KB takes ~2.45ms
        let t0 = Instant::now();
        let w0 = pacer.reserve(FILE_TRANSFER_CHUNK_BYTES, t0);
        let w1 = pacer.reserve(FILE_TRANSFER_CHUNK_BYTES, t0);
        assert_eq!(w0, Duration::ZERO);
        assert!(w1 >= Duration::from_micros(2000) && w1 <= Duration::from_micros(3000));
    }
}
