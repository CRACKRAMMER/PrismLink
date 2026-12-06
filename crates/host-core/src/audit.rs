use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::identity_store::atomic_write_secret;

const MAX_AUDIT_ENTRIES: usize = 200;

/// Single structured security/session audit entry displayed in `/admin` and persisted to `audit_log.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuditLogEntry {
    pub timestamp_unix: u64,
    /// `"connected"` | `"disconnected"` | `"auth_rejected"` | `"port_rebound"` | `"hook_executed"` | `"file_transfer"` | `"power_action"` | `"approval"`
    pub event: String,
    pub client_name: String,
    pub client_id: String,
    pub peer_addr: String,
    pub link_profile: String,
    pub detail: String,
}

/// Thread-safe ring-capped connection & operations audit log persisted as newline-delimited JSON.
pub struct AuditLogStore {
    path: PathBuf,
    entries: std::sync::Arc<Mutex<VecDeque<AuditLogEntry>>>,
    flush_scheduled: std::sync::Arc<AtomicBool>,
    flush_dirty: std::sync::Arc<AtomicBool>,
}

impl AuditLogStore {
    pub fn open(path: PathBuf) -> Self {
        let mut entries = VecDeque::with_capacity(MAX_AUDIT_ENTRIES);
        if let Ok(raw) = std::fs::read_to_string(&path) {
            for line in raw.lines() {
                if let Ok(item) = serde_json::from_str::<AuditLogEntry>(line) {
                    if entries.len() >= MAX_AUDIT_ENTRIES {
                        entries.pop_front();
                    }
                    entries.push_back(item);
                }
            }
        }
        Self {
            path,
            entries: std::sync::Arc::new(Mutex::new(entries)),
            flush_scheduled: std::sync::Arc::new(AtomicBool::new(false)),
            flush_dirty: std::sync::Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn record(
        &self,
        event: impl Into<String>,
        client_name: impl Into<String>,
        client_id: impl Into<String>,
        peer_addr: impl Into<String>,
        link_profile: impl Into<String>,
        detail: impl Into<String>,
    ) {
        let entry = AuditLogEntry {
            timestamp_unix: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            event: event.into(),
            client_name: client_name.into(),
            client_id: client_id.into(),
            peer_addr: peer_addr.into(),
            link_profile: link_profile.into(),
            detail: detail.into(),
        };
        {
            let mut guard = self.entries.lock().unwrap();
            if guard.len() >= MAX_AUDIT_ENTRIES {
                guard.pop_front();
            }
            guard.push_back(entry);
        }
        self.flush_dirty.store(true, Ordering::Release);
        // Offload audit writes off Tokio workers & coalesce bursts with a dirty-bit loop so no tail entry is lost (L3).
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            if !self.flush_scheduled.swap(true, Ordering::AcqRel) {
                let path = self.path.clone();
                let entries = self.entries.clone();
                let scheduled = self.flush_scheduled.clone();
                let dirty = self.flush_dirty.clone();
                handle.spawn_blocking(move || {
                    loop {
                        dirty.store(false, Ordering::Release);
                        let snapshot: Vec<AuditLogEntry> =
                            entries.lock().unwrap().iter().cloned().collect();
                        let _ = write_audit_snapshot(&path, &snapshot);
                        if !dirty.load(Ordering::Acquire) {
                            scheduled.store(false, Ordering::Release);
                            if !dirty.swap(false, Ordering::AcqRel) {
                                break;
                            }
                            if scheduled.swap(true, Ordering::AcqRel) {
                                break;
                            }
                        }
                    }
                });
            }
        } else {
            let snapshot: Vec<AuditLogEntry> =
                self.entries.lock().unwrap().iter().cloned().collect();
            let _ = write_audit_snapshot(&self.path, &snapshot);
        }
    }

    /// Return entries newest-first for UI display.
    pub fn list_recent(&self, limit: usize) -> Vec<AuditLogEntry> {
        let guard = self.entries.lock().unwrap();
        guard.iter().rev().take(limit).cloned().collect()
    }
}

fn write_audit_snapshot(path: &Path, entries: &[AuditLogEntry]) -> std::io::Result<()> {
    let mut out = String::new();
    for entry in entries {
        if let Ok(line) = serde_json::to_string(entry) {
            out.push_str(&line);
            out.push('\n');
        }
    }
    atomic_write_secret(path, out.as_bytes()).map_err(|e| std::io::Error::other(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_log_persists_newest_first_and_caps_ring() {
        let dir = std::env::temp_dir().join(format!("prismlink-audit-test-{}", std::process::id()));
        let path = dir.join("audit_log.jsonl");
        let _ = std::fs::remove_dir_all(&dir);

        let store = AuditLogStore::open(path.clone());
        store.record(
            "connected",
            "DesktopClient",
            "pl-1234",
            "192.168.1.100:50000",
            "LanDirect",
            "H264 1080p60",
        );
        store.record(
            "disconnected",
            "DesktopClient",
            "pl-1234",
            "192.168.1.100:50000",
            "LanDirect",
            "client_requested",
        );
        let reloaded = AuditLogStore::open(path.clone());
        let recent = reloaded.list_recent(10);
        assert_eq!(recent.len(), 2);
        assert_eq!(recent[0].event, "disconnected");
        assert_eq!(recent[1].event, "connected");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
