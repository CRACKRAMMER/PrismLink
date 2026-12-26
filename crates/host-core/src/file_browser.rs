use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use prismlink_media_common::{file_transfer::MAX_FOLDER_FILES, sanitize_transfer_filename};
use serde::{Deserialize, Serialize};

const MAX_LIST_ENTRIES: usize = 2000;

/// Single directory entry returned by `FileBrowserService::list_dir`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileBrowserEntryDto {
    pub name: String,
    pub rel_path: String,
    pub is_dir: bool,
    pub size_bytes: u64,
    pub modified_unix_secs: u64,
}

/// Directory listing snapshot scoped strictly within the Host's canonical root directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileBrowserListResult {
    pub current_path: String,
    pub root_label: String,
    pub entries: Vec<FileBrowserEntryDto>,
}

/// Security-hardened remote file browser strictly confined within a canonical root directory.
///
/// Guarantees:
/// - Every relative path is validated against NUL bytes, drive prefixes, backslashes, and `..`.
/// - Every resolved target (or parent for `mkdir`) is `canonicalize()`d and verified to satisfy
///   `canon.starts_with(&canon_root)`, blocking symlink escapes.
/// - Special files (FIFOs, sockets, device nodes) are ignored and never opened.
/// - Destructive deletion is disabled by default (`allow_delete == false`) and can NEVER delete
///   the root directory itself or follow a symlink outside the root.
#[derive(Debug, Clone)]
pub struct FileBrowserService {
    root_dir: PathBuf,
    allow_delete: bool,
}

impl FileBrowserService {
    pub fn new(root_dir: PathBuf, allow_delete: bool) -> Self {
        Self {
            root_dir,
            allow_delete,
        }
    }

    /// Resolve effective Host file browser root from `file_browser_root` (fallback: `fallback_save_dir`).
    pub fn from_settings(
        file_browser_root: Option<&str>,
        fallback_save_dir: &str,
        allow_delete: bool,
    ) -> Self {
        let root = file_browser_root
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(fallback_save_dir));
        Self::new(root, allow_delete)
    }

    /// Unconditional sensitive-path hard denylist protecting keys, credentials, and autostart folders
    /// even if the Host administrator explicitly overrides `file_browser_root` to `$HOME` (`H-3`).
    pub fn is_sensitive_denied_path(canon_path: &Path) -> bool {
        let comps: Vec<String> = canon_path
            .components()
            .filter_map(|c| match c {
                Component::Normal(s) => s.to_str().map(|v| v.to_ascii_lowercase()),
                _ => None,
            })
            .collect();
        if comps.is_empty() {
            return false;
        }
        if let Some(last) = comps.last()
            && matches!(
                last.as_str(),
                "host_identity.key"
                    | "client_identity.key"
                    | "device_identity.key"
                    | "paired_devices.toml"
                    | "adb_identity_rsa.pem"
                    | "commands.toml"
                    | "admin_session.json"
                    | "daemon-ipc.json"
                    | "daemon.toml"
                    | "host.toml"
                    | "authorized_clients.toml"
                    | "known_hosts.toml"
                    | "audit_log.jsonl"
                    | "web_tls_cert.pem"
                    | "web_tls_key.pem"
                    | ".prismlink-host"
                    | ".bashrc"
                    | ".zshrc"
                    | ".profile"
                    | ".bash_profile"
                    | ".zprofile"
                    | ".zshenv"
                    | ".xinitrc"
                    | ".xprofile"
            )
        {
            return true;
        }
        for c in &comps {
            if matches!(c.as_str(), ".ssh" | ".gnupg" | ".aws" | ".kube" | ".docker") {
                return true;
            }
        }
        for w in comps.windows(2) {
            if matches!(
                (w[0].as_str(), w[1].as_str()),
                ("library", "launchagents")
                    | ("library", "launchdaemons")
                    | ("application support", "prismlink")
                    | (".config", "prismlink")
                    | (".config", "autostart")
                    | (".config", "systemd")
                    | (".prismlink-host", _)
                    | ("roaming", "prismlink")
                    | ("local", "prismlink")
            ) {
                return true;
            }
        }
        for w in comps.windows(3) {
            if matches!(
                (w[0].as_str(), w[1].as_str(), w[2].as_str()),
                (".local", "share", "prismlink")
                    | (".local", "state", "prismlink")
                    | ("start menu", "programs", "startup")
            ) {
                return true;
            }
        }
        false
    }

    fn canonical_root(&self) -> Result<PathBuf, String> {
        if !self.root_dir.exists() {
            std::fs::create_dir_all(&self.root_dir).map_err(|e| {
                format!("create file browser root {}: {e}", self.root_dir.display())
            })?;
        }
        std::fs::canonicalize(&self.root_dir)
            .map_err(|e| format!("canonicalize file browser root: {e}"))
    }

    /// Validate a slash-separated relative path inside the browser root (allows `""` for root).
    fn parse_safe_rel_segments(raw: &str) -> Result<Vec<String>, String> {
        let stripped = raw.trim();
        if stripped.is_empty() {
            return Ok(Vec::new());
        }
        // Explicitly reject absolute POSIX/Windows paths BEFORE trimming trailing slashes so
        // inputs like `"/etc"` or `"/etc/passwd"` fail directly on `RootDir` validation.
        if stripped.starts_with('/') || stripped.starts_with('\\') {
            return Err("path traversal or absolute path rejected".to_owned());
        }
        let trimmed = stripped.trim_end_matches('/');
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        if trimmed.len() > 1024 || trimmed.contains('\0') || trimmed.contains('\\') {
            return Err("invalid characters in relative path".to_owned());
        }
        let p = Path::new(trimmed);
        let mut out = Vec::new();
        for comp in p.components() {
            match comp {
                Component::Normal(os) => {
                    let s = os
                        .to_str()
                        .ok_or_else(|| "non-UTF-8 path component".to_owned())?;
                    if s.is_empty() || s == "." || s == ".." || s.contains(':') {
                        return Err(format!("unsafe path component rejected: {s:?}"));
                    }
                    out.push(s.to_owned());
                }
                Component::CurDir => {}
                Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                    return Err("path traversal or absolute path rejected".to_owned());
                }
            }
        }
        if out.len() > 32 {
            return Err("path depth exceeds maximum (32)".to_owned());
        }
        Ok(out)
    }

    fn resolve_existing(&self, rel: &str) -> Result<(PathBuf, PathBuf, String), String> {
        let canon_root = self.canonical_root()?;
        let segments = Self::parse_safe_rel_segments(rel)?;
        let mut candidate = canon_root.clone();
        for seg in &segments {
            candidate.push(seg);
        }
        let canon_target =
            std::fs::canonicalize(&candidate).map_err(|e| format!("path unavailable: {e}"))?;
        if !canon_target.starts_with(&canon_root) {
            return Err("access denied: target escapes configured root directory".to_owned());
        }
        if Self::is_sensitive_denied_path(&canon_target) {
            return Err(
                "access denied: protected system or PrismLink configuration path".to_owned(),
            );
        }
        let rel_norm = segments.join("/");
        Ok((canon_root, canon_target, rel_norm))
    }

    pub fn list_dir(&self, rel: &str) -> Result<FileBrowserListResult, String> {
        let (canon_root, canon_dir, rel_norm) = self.resolve_existing(rel)?;
        let meta = std::fs::metadata(&canon_dir).map_err(|e| format!("stat directory: {e}"))?;
        if !meta.is_dir() {
            return Err("target path is not a directory".to_owned());
        }

        let mut entries = Vec::new();
        let read_dir = std::fs::read_dir(&canon_dir).map_err(|e| format!("read directory: {e}"))?;
        for item in read_dir {
            let Ok(ent) = item else { continue };
            let name = ent.file_name().to_string_lossy().into_owned();
            // Skip internal PrismLink `.part` staging files from directory browsing
            if name.starts_with(".prismlink-") && name.ends_with(".part") {
                continue;
            }
            let path = ent.path();
            // Never follow symlinks that escape `canon_root` or hit protected paths
            let Ok(canon_child) = std::fs::canonicalize(&path) else {
                continue;
            };
            if !canon_child.starts_with(&canon_root) || Self::is_sensitive_denied_path(&canon_child)
            {
                continue;
            }
            let Ok(cmeta) = std::fs::metadata(&canon_child) else {
                continue;
            };
            let is_dir = cmeta.is_dir();
            if !is_dir && !cmeta.is_file() {
                // Skip FIFOs, Unix sockets, and device nodes
                continue;
            }
            let modified_unix_secs = cmeta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let child_rel = if rel_norm.is_empty() {
                name.clone()
            } else {
                format!("{rel_norm}/{name}")
            };
            entries.push(FileBrowserEntryDto {
                name,
                rel_path: child_rel,
                is_dir,
                size_bytes: if is_dir { 0 } else { cmeta.len() },
                modified_unix_secs,
            });
            if entries.len() >= MAX_LIST_ENTRIES {
                break;
            }
        }

        // Directories first, then files, case-insensitive alphabetical order
        entries.sort_by(|a, b| {
            b.is_dir.cmp(&a.is_dir).then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
        });

        let root_label = canon_root
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("/")
            .to_owned();

        Ok(FileBrowserListResult {
            current_path: rel_norm,
            root_label,
            entries,
        })
    }

    pub fn mkdir(&self, rel: &str) -> Result<String, String> {
        let canon_root = self.canonical_root()?;
        let segments = Self::parse_safe_rel_segments(rel)?;
        let Some((last, parent_segs)) = segments.split_last() else {
            return Err("cannot mkdir empty root path".to_owned());
        };
        let safe_leaf = sanitize_transfer_filename(last)?;
        let mut parent = canon_root.clone();
        for seg in parent_segs {
            parent.push(seg);
        }
        let canon_parent =
            std::fs::canonicalize(&parent).map_err(|e| format!("parent directory missing: {e}"))?;
        if !canon_parent.starts_with(&canon_root)
            || !canon_parent.is_dir()
            || Self::is_sensitive_denied_path(&canon_parent)
        {
            return Err("access denied: parent escapes configured root directory".to_owned());
        }
        let target = canon_parent.join(&safe_leaf);
        if Self::is_sensitive_denied_path(&target) {
            return Err("access denied: protected configuration path".to_owned());
        }
        std::fs::create_dir(&target).map_err(|e| format!("mkdir failed: {e}"))?;
        let canon_created =
            std::fs::canonicalize(&target).map_err(|e| format!("verify mkdir: {e}"))?;
        if !canon_created.starts_with(&canon_root) {
            return Err("created directory escaped root".to_owned());
        }
        let mut norm = parent_segs.to_vec();
        norm.push(safe_leaf);
        Ok(norm.join("/"))
    }

    pub fn delete_entry(&self, rel: &str) -> Result<(), String> {
        if !self.allow_delete {
            return Err("remote deletion is disabled by Host policy (enable allow_file_browser_delete in /admin)".to_owned());
        }
        let canon_root = self.canonical_root()?;
        let segments = Self::parse_safe_rel_segments(rel)?;
        if segments.is_empty() {
            return Err("refusing to delete browser root directory".to_owned());
        }
        let (last, parent_segs) = segments.split_last().unwrap();
        let mut parent = canon_root.clone();
        for seg in parent_segs {
            parent.push(seg);
        }
        let canon_parent =
            std::fs::canonicalize(&parent).map_err(|e| format!("parent missing: {e}"))?;
        if !canon_parent.starts_with(&canon_root) {
            return Err("access denied: parent escapes root".to_owned());
        }
        let target = canon_parent.join(last);
        let sym_meta =
            std::fs::symlink_metadata(&target).map_err(|e| format!("stat target: {e}"))?;
        if sym_meta.file_type().is_symlink() {
            // Never recursively traverse symlinks; delete the link itself only if inside root.
            return Err("refusing to delete symlink via remote file browser".to_owned());
        }
        let canon_target =
            std::fs::canonicalize(&target).map_err(|e| format!("canonicalize target: {e}"))?;
        if canon_target == canon_root
            || !canon_target.starts_with(&canon_root)
            || Self::is_sensitive_denied_path(&canon_target)
        {
            return Err("access denied: target escapes configured root directory".to_owned());
        }
        if sym_meta.is_dir() {
            // Pre-scan entire subtree without following symlinks so deleting a parent directory
            // (e.g. `.config`, `Library`, `AppData`) can NEVER wipe protected config/autostart paths (M-1).
            Self::verify_dir_safe_to_delete(&canon_root, &canon_target)?;
            std::fs::remove_dir_all(&canon_target)
                .map_err(|e| format!("remove directory failed: {e}"))?;
        } else if sym_meta.is_file() {
            std::fs::remove_file(&canon_target).map_err(|e| format!("remove file failed: {e}"))?;
        } else {
            return Err("refusing to delete special file".to_owned());
        }
        Ok(())
    }

    fn verify_dir_safe_to_delete(canon_root: &Path, canon_dir: &Path) -> Result<(), String> {
        const MAX_SCAN_ENTRIES: usize = 50_000;
        let mut scanned = 0usize;
        let mut stack = vec![canon_dir.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let rd = std::fs::read_dir(&dir)
                .map_err(|e| format!("scan directory before delete: {e}"))?;
            for item in rd {
                scanned += 1;
                if scanned > MAX_SCAN_ENTRIES {
                    return Err(
                        "refusing recursive delete: directory tree exceeds safety scan limit"
                            .to_owned(),
                    );
                }
                let ent = item.map_err(|e| format!("scan directory entry: {e}"))?;
                let child = ent.path();
                if Self::is_sensitive_denied_path(&child) {
                    return Err(
                        "access denied: directory contains protected system or PrismLink configuration path"
                            .to_owned(),
                    );
                }
                let sm = std::fs::symlink_metadata(&child)
                    .map_err(|e| format!("stat descendant before delete: {e}"))?;
                if sm.file_type().is_symlink() {
                    if let Ok(resolved) = std::fs::canonicalize(&child)
                        && (!resolved.starts_with(canon_root)
                            || Self::is_sensitive_denied_path(&resolved))
                    {
                        return Err(
                            "access denied: directory contains symlink targeting protected or outside path"
                                .to_owned(),
                        );
                    }
                    continue;
                }
                if sm.is_dir() {
                    stack.push(child);
                }
            }
        }
        Ok(())
    }

    /// Resolve a file OR directory for Host->Client download (recursive folder download supported,
    /// returning `(canonical_path, relative_dir_for_client, total_bytes)` capped at 512 files).
    pub fn resolve_download_items(&self, rel: &str) -> Result<Vec<(PathBuf, String, u64)>, String> {
        let (canon_root, canon_target, _rel_norm) = self.resolve_existing(rel)?;
        let meta = std::fs::metadata(&canon_target).map_err(|e| format!("stat target: {e}"))?;
        if meta.is_file() {
            return Ok(vec![(canon_target, String::new(), meta.len())]);
        }
        if !meta.is_dir() {
            return Err("target is neither a regular file nor a directory".to_owned());
        }
        let root_folder_name = canon_target
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| sanitize_transfer_filename(s).ok())
            .unwrap_or_else(|| "folder".to_owned());

        let mut out = Vec::new();
        let mut stack: Vec<(PathBuf, String)> = vec![(canon_target, root_folder_name)];
        while let Some((dir, rel_dir)) = stack.pop() {
            for item in std::fs::read_dir(&dir).map_err(|e| format!("read folder: {e}"))? {
                let ent = item.map_err(|e| format!("read folder item: {e}"))?;
                let p = ent.path();
                // Skip symlinks during recursive download so they cannot loop or escape root.
                let sm =
                    std::fs::symlink_metadata(&p).map_err(|e| format!("stat folder item: {e}"))?;
                if sm.file_type().is_symlink() {
                    continue;
                }
                let cp =
                    std::fs::canonicalize(&p).map_err(|e| format!("resolve folder item: {e}"))?;
                if !cp.starts_with(&canon_root) || Self::is_sensitive_denied_path(&cp) {
                    continue;
                }
                if sm.is_dir() {
                    let name = ent.file_name();
                    let clean =
                        sanitize_transfer_filename(name.to_str().ok_or("invalid folder name")?)?;
                    stack.push((cp, format!("{rel_dir}/{clean}")));
                } else if sm.is_file() {
                    if out.len() == MAX_FOLDER_FILES {
                        return Err(format!("folder exceeds {MAX_FOLDER_FILES} files"));
                    }
                    out.push((cp, rel_dir.clone(), sm.len()));
                }
            }
        }
        if out.is_empty() {
            return Err("directory contains no downloadable regular files".to_owned());
        }
        Ok(out)
    }

    /// Resolve an existing target directory inside root for uploads (empty `rel` => root itself).
    pub fn resolve_upload_dir(&self, rel: &str) -> Result<PathBuf, String> {
        let (_root, canon_dir, _) = self.resolve_existing(rel)?;
        if !canon_dir.is_dir() {
            return Err("upload destination is not a directory".to_owned());
        }
        Ok(canon_dir)
    }

    /// Validate a full upload destination `(rel_dir, filename)` against root containment,
    /// symlink escapes, AND `is_sensitive_denied_path` across every intermediate segment and the
    /// final filename (H-2). Returns `(canonical_root, normalized_sub_dir, safe_filename)`.
    pub fn resolve_upload_target(
        &self,
        rel_dir: &str,
        filename: &str,
    ) -> Result<(PathBuf, Option<String>, String), String> {
        let canon_root = self.canonical_root()?;
        if Self::is_sensitive_denied_path(&canon_root) {
            return Err(
                "access denied: upload root is a protected system or PrismLink configuration path"
                    .to_owned(),
            );
        }
        let segments = Self::parse_safe_rel_segments(rel_dir)?;
        let safe_name = sanitize_transfer_filename(filename)?;

        let mut logical = canon_root.clone();
        for seg in &segments {
            let safe_seg = sanitize_transfer_filename(seg)?;
            logical.push(&safe_seg);
            if Self::is_sensitive_denied_path(&logical) {
                return Err(
                    "access denied: upload path targets a protected system or PrismLink configuration path"
                        .to_owned(),
                );
            }
            if let Ok(sm) = std::fs::symlink_metadata(&logical) {
                if sm.file_type().is_symlink() {
                    return Err("access denied: upload path traverses a symbolic link".to_owned());
                }
                let canon_seg = std::fs::canonicalize(&logical)
                    .map_err(|e| format!("canonicalize upload segment: {e}"))?;
                if !canon_seg.starts_with(&canon_root) || Self::is_sensitive_denied_path(&canon_seg)
                {
                    return Err(
                        "access denied: upload path escapes root or hits protected directory"
                            .to_owned(),
                    );
                }
            }
        }

        let final_logical = logical.join(&safe_name);
        if Self::is_sensitive_denied_path(&final_logical) {
            return Err(
                "access denied: upload target file is a protected system or PrismLink configuration path"
                    .to_owned(),
            );
        }
        if let Ok(sm) = std::fs::symlink_metadata(&final_logical) {
            if sm.file_type().is_symlink() {
                return Err("access denied: upload target is a symbolic link".to_owned());
            }
            if let Ok(canon_final) = std::fs::canonicalize(&final_logical)
                && (!canon_final.starts_with(&canon_root)
                    || Self::is_sensitive_denied_path(&canon_final))
            {
                return Err(
                    "access denied: upload target escapes root or hits protected path".to_owned(),
                );
            }
        }

        let norm_sub = if segments.is_empty() {
            None
        } else {
            Some(segments.join("/"))
        };
        Ok((canon_root, norm_sub, safe_name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prismlink_media_common::{IncomingFileReceiver, sha256_bytes};

    #[test]
    fn file_browser_enforces_root_containment_blocks_symlink_escape_and_resumes_offset() {
        let base = std::env::temp_dir().join(format!(
            "prismlink-fb-test-{}",
            std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let root = base.join("root");
        let outside = base.join("outside");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), b"top-secret").unwrap();
        std::fs::write(root.join("hello.txt"), b"hello-world").unwrap();

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("escape_link.txt"))
                .unwrap();
            std::os::unix::fs::symlink(&outside, root.join("escape_dir")).unwrap();
        }

        let svc = FileBrowserService::new(root.clone(), false);

        // 1. Listing hides escaping symlinks and shows legitimate files
        let listed = svc.list_dir("").unwrap();
        assert_eq!(listed.entries.len(), 1);
        assert_eq!(listed.entries[0].name, "hello.txt");
        assert_eq!(listed.entries[0].size_bytes, 11);

        // 2. Traversal (`..`), absolute paths, and symlink escapes MUST all fail
        assert!(svc.list_dir("../outside").is_err());
        assert!(svc.list_dir("/etc").is_err());
        #[cfg(unix)]
        {
            assert!(svc.list_dir("escape_dir").is_err());
            assert!(svc.resolve_download_items("escape_link.txt").is_err());
        }

        // 3. Mkdir creates nested safe directory; delete rejected when allow_delete == false
        let created_rel = svc.mkdir("projects").unwrap();
        assert_eq!(created_rel, "projects");
        assert!(svc.delete_entry("projects").is_err());
        assert!(svc.delete_entry("").is_err());

        // 4. Delete permitted when allow_delete == true, but root & symlinks still protected
        let svc_del = FileBrowserService::new(root.clone(), true);
        assert!(svc_del.delete_entry("").is_err());
        #[cfg(unix)]
        assert!(svc_del.delete_entry("escape_link.txt").is_err());
        svc_del.delete_entry("projects").unwrap();
        assert!(!root.join("projects").exists());

        // 5. Resumable `.part` transfer + relative_dir verification!
        let payload = vec![0x5Au8; 96 * 1024 + 123];
        let digest = sha256_bytes(&payload);
        let split = 48 * 1024;
        {
            let (mut r1, off1) = IncomingFileReceiver::create_resumable(
                1,
                &root,
                Some("nested/sub"),
                "big.bin",
                payload.len() as u64,
                digest,
                10 * 1024 * 1024,
                0,
            )
            .unwrap();
            assert_eq!(off1, 0);
            r1.write_chunk(0, &payload[..split]).unwrap();
            // Simulate abrupt network drop: r1 drops WITHOUT calling finish(), preserving `.part`!
        }
        // Resume transfer: must report exact accepted_resume_offset == split and verify full SHA-256!
        let (mut r2, off2) = IncomingFileReceiver::create_resumable(
            2,
            &root,
            Some("nested/sub"),
            "big.bin",
            payload.len() as u64,
            digest,
            10 * 1024 * 1024,
            0,
        )
        .unwrap();
        assert_eq!(off2, split as u64);
        r2.write_chunk(off2, &payload[split..]).unwrap();
        let saved = r2.finish().unwrap();
        assert!(saved.starts_with(std::fs::canonicalize(&root).unwrap().join("nested/sub")));
        assert_eq!(std::fs::read(&saved).unwrap(), payload);

        // Traversal in relative_dir MUST be rejected
        assert!(
            IncomingFileReceiver::create_resumable(
                3,
                &root,
                Some("../outside"),
                "evil.bin",
                4,
                sha256_bytes(b"evil"),
                1024,
                0,
            )
            .is_err()
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sensitive_paths_blocked_under_home_root() {
        let base = std::env::temp_dir().join(format!("prismlink-fb-h3-{}", rand::random::<u32>()));
        let ssh_dir = base.join(".ssh");
        let cfg_dir = base.join(".config").join("prismlink");
        let docs_dir = base.join("docs");
        std::fs::create_dir_all(&ssh_dir).unwrap();
        std::fs::create_dir_all(&cfg_dir).unwrap();
        std::fs::create_dir_all(&docs_dir).unwrap();
        std::fs::write(ssh_dir.join("id_ed25519"), b"SECRET_KEY").unwrap();
        std::fs::write(cfg_dir.join("host.toml"), b"hash = 'secret'").unwrap();
        std::fs::write(docs_dir.join("readme.txt"), b"hello").unwrap();

        assert!(FileBrowserService::is_sensitive_denied_path(
            &std::fs::canonicalize(ssh_dir.join("id_ed25519")).unwrap()
        ));
        assert!(FileBrowserService::is_sensitive_denied_path(
            &std::fs::canonicalize(cfg_dir.join("host.toml")).unwrap()
        ));

        let svc = FileBrowserService::new(base.clone(), true);
        let root_listing = svc.list_dir("").expect("list simulated HOME root");
        assert!(root_listing.entries.iter().any(|e| e.name == "docs"));
        assert!(
            !root_listing.entries.iter().any(|e| e.name == ".ssh"),
            ".ssh must never appear in listing even when root == HOME"
        );
        assert!(svc.list_dir(".ssh").is_err());
        assert!(svc.mkdir(".ssh/injected").is_err());
        assert!(svc.delete_entry(".ssh/id_ed25519").is_err());
        assert!(svc.list_dir(".config/prismlink").is_err());

        // H-2: resolve_upload_target MUST reject uploads into sensitive subpaths or protected filenames
        assert!(
            svc.resolve_upload_target("Library/LaunchAgents", "evil.plist")
                .is_err()
        );
        assert!(
            svc.resolve_upload_target("Start Menu/Programs/Startup", "evil.bat")
                .is_err()
        );
        assert!(
            svc.resolve_upload_target(".config/autostart", "evil.desktop")
                .is_err()
        );
        assert!(
            svc.resolve_upload_target(".config/systemd/user", "evil.service")
                .is_err()
        );
        assert!(
            svc.resolve_upload_target(".config/prismlink", "host.toml")
                .is_err()
        );
        assert!(svc.resolve_upload_target("", ".bashrc").is_err());
        assert!(svc.resolve_upload_target("", ".zshrc").is_err());
        assert!(svc.resolve_upload_target("docs", "report.pdf").is_ok());

        // M-1: delete_entry MUST refuse recursively deleting a parent dir containing sensitive children
        assert!(
            svc.delete_entry(".config").is_err(),
            "deleting .config containing .config/prismlink must be rejected"
        );
        assert!(
            cfg_dir.join("host.toml").is_file(),
            "host.toml must survive blocked delete"
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
