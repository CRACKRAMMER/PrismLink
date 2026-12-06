use std::process::{Command, Stdio};
use std::sync::Mutex;

use prismlink_host_core::{HostError, PrivacyModeBackend};
use tracing::info;

#[derive(Default)]
struct MacPrivacyState {
    display_slept: bool,
    input_locked: bool,
}

/// macOS privacy mode guard (`pmset displaysleepnow` + wake via `caffeinate -u -t 1` on restore).
/// Unconditionally wakes the display on `Drop`.
pub struct MacOsPrivacyGuard {
    state: Mutex<MacPrivacyState>,
}

impl Default for MacOsPrivacyGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl MacOsPrivacyGuard {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(MacPrivacyState::default()),
        }
    }
}

impl PrivacyModeBackend for MacOsPrivacyGuard {
    fn is_supported(&self) -> bool {
        std::path::Path::new("/usr/bin/pmset").is_file()
    }

    fn set_privacy_mode(
        &self,
        black_screen: bool,
        lock_physical_input: bool,
    ) -> Result<String, HostError> {
        let mut st = self.state.lock().unwrap();
        let mut notes = Vec::new();
        if black_screen && !st.display_slept {
            let ok = Command::new("/usr/bin/pmset")
                .arg("displaysleepnow")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if ok {
                st.display_slept = true;
                notes.push("display=sleep".to_owned());
            } else {
                notes.push("display=degraded".to_owned());
            }
        } else if !black_screen && st.display_slept {
            let _ = Command::new("/usr/bin/caffeinate")
                .args(["-u", "-t", "1"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            st.display_slept = false;
            notes.push("display=wake".to_owned());
        }
        st.input_locked = lock_physical_input;
        if lock_physical_input {
            notes.push("input_lock=advisory".to_owned());
        }
        let summary = if notes.is_empty() {
            "privacy unchanged".to_owned()
        } else {
            notes.join(", ")
        };
        info!(black_screen, lock_physical_input, %summary, "Updated macOS privacy guard");
        Ok(summary)
    }

    fn restore(&self) {
        let mut st = self.state.lock().unwrap();
        if st.display_slept {
            let _ = Command::new("/usr/bin/caffeinate")
                .args(["-u", "-t", "1"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            st.display_slept = false;
        }
        st.input_locked = false;
    }
}

impl Drop for MacOsPrivacyGuard {
    fn drop(&mut self) {
        self.restore();
    }
}
