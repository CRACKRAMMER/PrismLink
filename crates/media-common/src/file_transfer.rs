use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use rand::RngCore;
use sha2::{Digest, Sha256};

pub const MAX_FOLDER_FILES: usize = 512;
pub const FILE_OFFER_TIMEOUT: Duration = Duration::from_secs(15);

const MAX_RESUMABLE_PARTS_PER_DIR: usize = 64;
const MAX_RESUMABLE_PARTS_GLOBAL: usize = 128;
const MAX_RESUMABLE_PART_SCAN_DIRS: usize = 256;
const RESUMABLE_PART_TTL: Duration = Duration::from_secs(24 * 3600);

fn active_part_paths() -> &'static Mutex<HashSet<PathBuf>> {
    static ACTIVE: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
    ACTIVE.get_or_init(|| Mutex::new(HashSet::new()))
}

struct ActivePartLock {
    path: PathBuf,
}

impl ActivePartLock {
    fn acquire(path: &Path) -> Result<Self, String> {
        let mut set = active_part_paths().lock().unwrap();
        if set.contains(path) {
            return Err("concurrent transfer for identical destination file already active".into());
        }
        set.insert(path.to_path_buf());
        Ok(Self {
            path: path.to_path_buf(),
        })
    }
}

impl Drop for ActivePartLock {
    fn drop(&mut self) {
        active_part_paths().lock().unwrap().remove(&self.path);
    }
}

fn prune_and_check_part_quota(
    save_root: &Path,
    target_dir: &Path,
    candidate_part: &Path,
) -> Result<(), String> {
    let active = active_part_paths().lock().unwrap();
    let now = SystemTime::now();
    let mut dir_inactive = 0usize;
    let mut global_inactive = 0usize;
    let mut stack: Vec<(PathBuf, usize)> = vec![(save_root.to_path_buf(), 0)];
    let mut visited_dirs = 0usize;

    while let Some((dir, depth)) = stack.pop() {
        if visited_dirs >= MAX_RESUMABLE_PART_SCAN_DIRS {
            break;
        }
        visited_dirs += 1;
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        let is_target_dir = dir == target_dir;
        for ent in rd.flatten() {
            let p = ent.path();
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if depth < 8 {
                    stack.push((p, depth + 1));
                }
                continue;
            }
            let name = ent.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !(name_str.starts_with(".prismlink-resume-") && name_str.ends_with(".part")) {
                continue;
            }
            if active.contains(&p) || p == candidate_part {
                continue;
            }
            let stale = meta
                .modified()
                .ok()
                .and_then(|m| now.duration_since(m).ok())
                .is_some_and(|age| age > RESUMABLE_PART_TTL);
            if stale {
                let _ = std::fs::remove_file(&p);
            } else {
                global_inactive += 1;
                if is_target_dir {
                    dir_inactive += 1;
                }
            }
        }
    }
    if !candidate_part.exists() && dir_inactive >= MAX_RESUMABLE_PARTS_PER_DIR {
        return Err(format!(
            "too many pending partial transfers in directory (limit {MAX_RESUMABLE_PARTS_PER_DIR})"
        ));
    }
    if !candidate_part.exists() && global_inactive >= MAX_RESUMABLE_PARTS_GLOBAL {
        return Err(format!(
            "too many pending partial transfers across save root (limit {MAX_RESUMABLE_PARTS_GLOBAL})"
        ));
    }
    Ok(())
}

/// Strictly sized inside `[16 KB, 32 KB]` (24 KB) to prevent kernel TCP send-buffer bloat
/// from delaying `P0` control signaling and discrete input frames.
pub const FILE_TRANSFER_CHUNK_BYTES: usize = 24 * 1024;

fn is_windows_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

/// Strictly validate a single-segment safe basename for incoming file transfers.
/// Rejects path traversal (`..`), path separators (`/` and `\`), drive prefixes (`:`),
/// control characters, NUL bytes, leading/trailing dots (checked AFTER character stripping, M-4),
/// Windows reserved device names, and empty filenames.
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
    // Trim surrounding whitespace and trailing dots/spaces (Windows path normalization edge case).
    let cleaned = cleaned.trim().trim_end_matches(['.', ' ']).to_owned();
    if cleaned.is_empty()
        || cleaned.starts_with('.')
        || cleaned == "."
        || cleaned == ".."
        || cleaned.contains("..")
        || cleaned.len() > 200
        || is_windows_reserved_device_name(&cleaned)
    {
        return Err(format!("invalid sanitized filename: {raw:?}"));
    }
    Ok(cleaned)
}

/// Strictly validate an optional slash-separated relative subdirectory path for recursive folder
/// transfers (e.g. `"project/assets"`). Rejects absolute paths, backslashes, `..`, dotfiles,
/// Windows reserved device names, NUL/control characters, and excessive nesting (> 16 levels).
pub fn sanitize_relative_dir(raw: &str) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(PathBuf::new());
    }
    if trimmed.len() > 256 || trimmed.contains('\0') || trimmed.contains('\\') {
        return Err(format!("invalid relative_dir: {raw:?}"));
    }
    if trimmed.starts_with('/') || trimmed.contains(':') {
        return Err(format!(
            "absolute or drive-qualified relative_dir rejected: {raw:?}"
        ));
    }
    let mut out = PathBuf::new();
    let mut depth = 0usize;
    for seg in trimmed.split('/') {
        if seg.is_empty() {
            continue;
        }
        depth += 1;
        if depth > 16 {
            return Err("relative_dir nesting depth exceeds 16".to_owned());
        }
        let clean = sanitize_transfer_filename(seg)?;
        out.push(clean);
    }
    Ok(out)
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
    _active_lock: Option<ActivePartLock>,
    file: Option<File>,
    expected_bytes: u64,
    received_bytes: u64,
    expected_sha256: [u8; 32],
    hasher: Sha256,
    finalized: bool,
    keep_part_on_drop: bool,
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

        let mut rand_suffix = [0u8; 8];
        rand::rngs::OsRng.fill_bytes(&mut rand_suffix);
        let rand_hex = u64::from_be_bytes(rand_suffix);
        let part_name = format!(
            ".prismlink-{transfer_id}-{}-{rand_hex:016x}.part",
            std::process::id()
        );
        let part_path = canon_dir.join(part_name);
        let mut opts = OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let file = opts
            .open(&part_path)
            .map_err(|e| format!("open part file {}: {e}", part_path.display()))?;

        Ok(Self {
            transfer_id,
            save_dir: canon_dir,
            safe_name,
            part_path,
            _active_lock: None,
            file: Some(file),
            expected_bytes,
            received_bytes: 0,
            expected_sha256,
            hasher: Sha256::new(),
            finalized: false,
            keep_part_on_drop: false,
        })
    }

    /// Create or resume a `.part` transfer keyed deterministically by `(safe_name, expected_sha256)`.
    /// Supports safe nested `relative_dir` subdirectories (for recursive folder uploads/downloads)
    /// and verifies + pre-hashes any existing `.part` prefix bytes so resumption guarantees full-file
    /// SHA-256 integrity on completion!
    #[allow(clippy::too_many_arguments)]
    pub fn create_resumable(
        transfer_id: u64,
        save_dir: &Path,
        relative_dir: Option<&str>,
        raw_filename: &str,
        expected_bytes: u64,
        expected_sha256: [u8; 32],
        max_bytes: u64,
        requested_resume_offset: u64,
    ) -> Result<(Self, u64), String> {
        if expected_bytes > max_bytes {
            return Err(format!(
                "file size {} bytes exceeds limit {} bytes",
                expected_bytes, max_bytes
            ));
        }
        let safe_name = sanitize_transfer_filename(raw_filename)?;
        let rel_sub = match relative_dir {
            Some(r) if !r.trim().is_empty() => sanitize_relative_dir(r)?,
            _ => PathBuf::new(),
        };
        std::fs::create_dir_all(save_dir)
            .map_err(|e| format!("create save_dir {}: {e}", save_dir.display()))?;
        let canon_base = std::fs::canonicalize(save_dir)
            .map_err(|e| format!("canonicalize save_dir {}: {e}", save_dir.display()))?;
        let target_dir = if rel_sub.as_os_str().is_empty() {
            canon_base.clone()
        } else {
            let mut cur = canon_base.clone();
            for comp in rel_sub.components() {
                cur.push(comp);
                match std::fs::symlink_metadata(&cur) {
                    Ok(meta) => {
                        if meta.file_type().is_symlink() {
                            return Err("relative_dir escaped save_dir via symlink".to_owned());
                        }
                        if !meta.is_dir() {
                            return Err("relative_dir component is not a directory".to_owned());
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {
                        std::fs::create_dir(&cur)
                            .map_err(|ce| format!("create relative_dir {}: {ce}", cur.display()))?;
                    }
                    Err(e) => {
                        return Err(format!("stat relative_dir {}: {e}", cur.display()));
                    }
                }
                let canon_step = std::fs::canonicalize(&cur)
                    .map_err(|e| format!("canonicalize relative_dir {}: {e}", cur.display()))?;
                if !canon_step.starts_with(&canon_base) {
                    return Err("relative_dir escaped save_dir via symlink".to_owned());
                }
                cur = canon_step;
            }
            cur
        };

        // Deterministic resumable `.part` key derived from expected SHA-256 + filename hash.
        let mut key_hasher = Sha256::new();
        key_hasher.update(expected_sha256);
        key_hasher.update(safe_name.as_bytes());
        let key_digest = key_hasher.finalize();
        let key_hex: String = key_digest[..8].iter().map(|b| format!("{b:02x}")).collect();
        let part_path = target_dir.join(format!(".prismlink-resume-{key_hex}.part"));
        prune_and_check_part_quota(&canon_base, &target_dir, &part_path)?;
        let active_lock = ActivePartLock::acquire(&part_path)?;

        let mut hasher = Sha256::new();
        let mut accepted_offset = 0u64;

        let existing_regular = std::fs::symlink_metadata(&part_path)
            .ok()
            .filter(|m| m.file_type().is_file())
            .map(|m| m.len());

        let file = if let Some(existing_len) = existing_regular {
            let resume_cap = if requested_resume_offset > 0 {
                existing_len
                    .min(requested_resume_offset)
                    .min(expected_bytes)
            } else {
                existing_len.min(expected_bytes)
            };
            let mut opts = OpenOptions::new();
            opts.read(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
            }
            let mut f = opts
                .open(&part_path)
                .map_err(|e| format!("open existing part file {}: {e}", part_path.display()))?;
            if resume_cap > 0 {
                let mut remaining = resume_cap;
                let mut buf = [0u8; 64 * 1024];
                while remaining > 0 {
                    let want = (remaining as usize).min(buf.len());
                    let n = f
                        .read(&mut buf[..want])
                        .map_err(|e| format!("read resume prefix: {e}"))?;
                    if n == 0 {
                        break;
                    }
                    hasher.update(&buf[..n]);
                    accepted_offset += n as u64;
                    remaining -= n as u64;
                }
            }
            f.set_len(accepted_offset)
                .map_err(|e| format!("truncate resume part: {e}"))?;
            f.seek(SeekFrom::Start(accepted_offset))
                .map_err(|e| format!("seek resume part: {e}"))?;
            f
        } else {
            // Remove any non-regular/stale entry safely if present? Never overwrite symlinks!
            let mut opts = OpenOptions::new();
            opts.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
            }
            opts.open(&part_path)
                .map_err(|e| format!("open resumable part file {}: {e}", part_path.display()))?
        };

        Ok((
            Self {
                transfer_id,
                save_dir: target_dir,
                safe_name,
                part_path,
                _active_lock: Some(active_lock),
                file: Some(file),
                expected_bytes,
                received_bytes: accepted_offset,
                expected_sha256,
                hasher,
                finalized: false,
                keep_part_on_drop: true,
            },
            accepted_offset,
        ))
    }

    /// Discard `.part` file explicitly on user cancel or unrecoverable integrity error.
    pub fn discard_part(&mut self) {
        self.keep_part_on_drop = false;
        self.file.take();
        let _ = std::fs::remove_file(&self.part_path);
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

    /// Flush, verify SHA-256 integrity, and atomically link/rename `.part` to a non-clobbering path.
    /// Returns both the final path and the verified 32-byte SHA-256 digest (avoiding a second disk read).
    pub fn finish_with_digest(mut self) -> Result<(PathBuf, [u8; 32]), String> {
        if self.received_bytes != self.expected_bytes {
            return Err(format!(
                "incomplete transfer: received {} of {} bytes",
                self.received_bytes, self.expected_bytes
            ));
        }
        if let Some(mut f) = self.file.take() {
            f.flush().map_err(|e| format!("flush part file: {e}"))?;
            f.sync_data().map_err(|e| format!("sync part file: {e}"))?;
        }
        let actual = self.hasher.clone().finalize();
        if actual.as_slice() != self.expected_sha256.as_slice() {
            // Corrupted `.part` MUST be discarded even for resumable transfers so a broken prefix
            // never permanently poisons future retries.
            self.keep_part_on_drop = false;
            return Err("SHA-256 integrity mismatch; discarded temporary file".to_owned());
        }
        let mut verified_digest = [0u8; 32];
        verified_digest.copy_from_slice(&actual);

        // Atomic non-clobbering finalization (fixes TOCTOU overwrite between exists() and rename(), M-4).
        let stem = Path::new(&self.safe_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&self.safe_name)
            .to_owned();
        let ext = Path::new(&self.safe_name)
            .extension()
            .and_then(|s| s.to_str())
            .map(str::to_owned);

        for attempt in 0u32..10_000 {
            let candidate_name = if attempt == 0 {
                self.safe_name.clone()
            } else {
                match ext.as_deref() {
                    Some(e) if !e.is_empty() => format!("{stem} ({attempt}).{e}"),
                    _ => format!("{stem} ({attempt})"),
                }
            };
            let candidate = self.save_dir.join(&candidate_name);
            if !candidate.starts_with(&self.save_dir) {
                return Err("refused path escaping save_dir".to_owned());
            }
            match std::fs::hard_link(&self.part_path, &candidate) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&self.part_path);
                    self.finalized = true;
                    return Ok((candidate, verified_digest));
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(_) => {
                    // Fallback on filesystems without hard-link support (e.g., FAT32/exFAT):
                    // preserve non-clobbering check + rename.
                    let final_path = allocate_non_clobbering_path(&self.save_dir, &self.safe_name);
                    if !final_path.starts_with(&self.save_dir) {
                        return Err("refused path escaping save_dir".to_owned());
                    }
                    std::fs::rename(&self.part_path, &final_path)
                        .map_err(|re| format!("atomic rename to {}: {re}", final_path.display()))?;
                    self.finalized = true;
                    return Ok((final_path, verified_digest));
                }
            }
        }
        Err("exhausted non-clobbering filename attempts".to_owned())
    }

    /// Flush, verify SHA-256 integrity, and atomically finalize `.part` to a non-clobbering path.
    pub fn finish(self) -> Result<PathBuf, String> {
        self.finish_with_digest().map(|(path, _)| path)
    }
}

impl Drop for IncomingFileReceiver {
    fn drop(&mut self) {
        self.file.take();
        if !self.finalized && !self.keep_part_on_drop {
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
        assert!(sanitize_transfer_filename(":.bashrc").is_err());
        assert!(sanitize_transfer_filename("CON").is_err());
        assert!(sanitize_transfer_filename("nul.txt").is_err());
        assert!(sanitize_transfer_filename("COM1.log").is_err());
        assert!(sanitize_transfer_filename("   ").is_err());
        assert!(sanitize_transfer_filename("...").is_err());
        assert!(sanitize_transfer_filename("bad\0name.txt").is_err());
        assert_eq!(
            sanitize_transfer_filename("trailingdot.txt.").unwrap(),
            "trailingdot.txt"
        );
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

    #[test]
    fn resumable_part_global_quota_blocks_nested_subdir_flood() {
        let dir =
            std::env::temp_dir().join(format!("prismlink-part-global-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Populate 3 subdirectories with 43 `.part` files each (= 129 > MAX_RESUMABLE_PARTS_GLOBAL = 128).
        for sub_idx in 0..3usize {
            let sub = dir.join(format!("sub_{sub_idx}"));
            std::fs::create_dir_all(&sub).unwrap();
            for file_idx in 0..43usize {
                let p = sub.join(format!(
                    ".prismlink-resume-{sub_idx:02x}{file_idx:02x}.part"
                ));
                std::fs::write(&p, b"partial").unwrap();
            }
        }
        let res = IncomingFileReceiver::create_resumable(
            999,
            &dir,
            Some("fresh_sub"),
            "payload.bin",
            1024,
            [0x33u8; 32],
            10 * 1024 * 1024,
            0,
        );
        assert!(
            res.is_err(),
            "nested subdirectory `.part` flood exceeding MAX_RESUMABLE_PARTS_GLOBAL must be rejected"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
