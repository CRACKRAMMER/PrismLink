use std::fs::OpenOptions;
use std::os::fd::OwnedFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Mutex;

use prismlink_host_core::{HostError, PrivacyModeBackend};
use tracing::{info, warn};

/// Linux `EVIOCGRAB` ioctl (`_IOW('E', 0x90, int)` = `0x4004_4590`) for exclusive evdev grab.
#[cfg(target_os = "linux")]
const EVIOCGRAB: libc::c_ulong = 0x4004_4590;

#[derive(Default)]
struct PrivacyState {
    dpms_blanked: bool,
    grabbed_fds: Vec<OwnedFd>,
}

/// Dual-layer zero-`sudo` Linux privacy mode guard (RAII `Drop` guarantees full restoration):
/// - **Layer 1 (Visual)**: `kscreen-doctor --dpms off/on` (KDE Wayland; gracefully skipped if absent).
/// - **Layer 2 (Physical input lock)**: Optional `EVIOCGRAB` on physical `/dev/input/event*` devices
///   (explicitly skipping virtual/`uinput`/PrismLink devices so remote EIS/gamepad input is never blocked!).
pub struct LinuxPrivacyGuard {
    state: Mutex<PrivacyState>,
}

impl Default for LinuxPrivacyGuard {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxPrivacyGuard {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(PrivacyState::default()),
        }
    }

    fn find_kscreen_doctor() -> Option<&'static str> {
        ["/usr/bin/kscreen-doctor", "/usr/local/bin/kscreen-doctor"]
            .into_iter()
            .find(|&cand| Path::new(cand).is_file())
    }

    fn find_bin(cands: &[&'static str]) -> Option<&'static str> {
        cands.iter().copied().find(|cand| Path::new(cand).is_file())
    }

    /// Multi-desktop Linux DPMS blanking:
    /// 1. KDE Plasma 6 (`kscreen-doctor --dpms off|on`)
    /// 2. wlroots compositors (`wlopm --off '*' | --on '*'`)
    /// 3. GNOME Mutter (`busctl --user set-property org.gnome.Mutter.DisplayConfig ... PowerSaveMode`)
    /// 4. X11/XWayland (`xset dpms force off|on`)
    fn set_dpms(off: bool) -> Result<bool, String> {
        let arg = if off { "off" } else { "on" };
        if let Some(bin) = Self::find_kscreen_doctor() {
            let status = Command::new(bin)
                .args(["--dpms", arg])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map_err(|e| format!("kscreen-doctor --dpms {arg} failed: {e}"))?;
            if status.success() {
                return Ok(true);
            }
        }
        if let Some(bin) = Self::find_bin(&["/usr/bin/wlopm", "/usr/local/bin/wlopm"]) {
            let flag = if off { "--off" } else { "--on" };
            let status = Command::new(bin)
                .args([flag, "*"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map_err(|e| format!("wlopm {flag} failed: {e}"))?;
            if status.success() {
                return Ok(true);
            }
        }
        if let Some(bin) = Self::find_bin(&["/usr/bin/busctl", "/bin/busctl"]) {
            let mode = if off { "1" } else { "0" };
            let status = Command::new(bin)
                .args([
                    "--user",
                    "set-property",
                    "org.gnome.Mutter.DisplayConfig",
                    "/org/gnome/Mutter/DisplayConfig",
                    "org.gnome.Mutter.DisplayConfig",
                    "PowerSaveMode",
                    "i",
                    mode,
                ])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if status.is_ok_and(|s| s.success()) {
                return Ok(true);
            }
        }
        if std::env::var_os("DISPLAY").is_some()
            && let Some(bin) = Self::find_bin(&["/usr/bin/xset", "/usr/local/bin/xset"])
        {
            let status = Command::new(bin)
                .args(["dpms", "force", arg])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if status.is_ok_and(|s| s.success()) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Decide whether `/sys/class/input/<event_name>` represents a physical device safe to grab.
    /// Virtual/uinput (`bustype == 0x06`) and PrismLink/KWin EIS devices MUST NEVER be grabbed.
    pub(crate) fn is_grabbable_physical_evdev(name: &str, bustype_hex: Option<&str>) -> bool {
        let lower = name.to_ascii_lowercase();
        if lower.contains("prismlink")
            || lower.contains("libei")
            || lower.contains("kwin")
            || lower.contains("virtual")
            || lower.contains("uinput")
            || lower.contains("power button")
            || lower.contains("sleep button")
            || lower.contains("lid switch")
        {
            return false;
        }
        if let Some(bt) = bustype_hex {
            let trimmed = bt.trim().trim_start_matches("0x").trim_start_matches("0X");
            // BUS_VIRTUAL = 0x0006
            if u16::from_str_radix(trimmed, 16).ok() == Some(0x0006) {
                return false;
            }
        }
        true
    }

    fn grab_physical_evdev_devices() -> Vec<OwnedFd> {
        let mut grabbed = Vec::new();
        let Ok(entries) = std::fs::read_dir("/dev/input") else {
            return grabbed;
        };
        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().into_owned();
            if !fname.starts_with("event") {
                continue;
            }
            let sys_base = Path::new("/sys/class/input").join(&fname).join("device");
            let dev_name = std::fs::read_to_string(sys_base.join("name"))
                .unwrap_or_default()
                .trim()
                .to_owned();
            let bustype = std::fs::read_to_string(sys_base.join("id/bustype")).ok();
            if !Self::is_grabbable_physical_evdev(&dev_name, bustype.as_deref()) {
                continue;
            }
            let dev_path = entry.path();
            let file = match OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC)
                .open(&dev_path)
            {
                Ok(f) => f,
                Err(_) => continue,
            };
            let fd = OwnedFd::from(file);
            let grab_arg: libc::c_ulong = 1;
            let rc = unsafe {
                libc::ioctl(
                    std::os::fd::AsRawFd::as_raw_fd(&fd),
                    EVIOCGRAB as _,
                    grab_arg,
                )
            };
            if rc == 0 {
                grabbed.push(fd);
            }
        }
        grabbed
    }

    fn release_grabbed_fds(fds: &mut Vec<OwnedFd>) {
        for fd in fds.drain(..) {
            let ungrab_arg: libc::c_ulong = 0;
            let _ = unsafe {
                libc::ioctl(
                    std::os::fd::AsRawFd::as_raw_fd(&fd),
                    EVIOCGRAB as _,
                    ungrab_arg,
                )
            };
            drop(fd);
        }
    }
}

impl PrivacyModeBackend for LinuxPrivacyGuard {
    fn is_supported(&self) -> bool {
        Self::find_kscreen_doctor().is_some() || Path::new("/dev/input").is_dir()
    }

    fn set_privacy_mode(
        &self,
        black_screen: bool,
        lock_physical_input: bool,
    ) -> Result<String, HostError> {
        let mut st = self.state.lock().unwrap();
        let mut notes = Vec::new();

        if black_screen {
            if !st.dpms_blanked {
                match Self::set_dpms(true) {
                    Ok(true) => {
                        st.dpms_blanked = true;
                        notes.push("dpms=off".to_owned());
                    }
                    Ok(false) => {
                        notes.push("dpms=unavailable".to_owned());
                    }
                    Err(e) => {
                        warn!(error = %e, "Privacy mode DPMS off failed (graceful degrade)");
                        notes.push("dpms=degraded".to_owned());
                    }
                }
            }
        } else if st.dpms_blanked {
            let _ = Self::set_dpms(false);
            st.dpms_blanked = false;
            notes.push("dpms=on".to_owned());
        }

        if lock_physical_input {
            if st.grabbed_fds.is_empty() {
                let grabbed = Self::grab_physical_evdev_devices();
                let count = grabbed.len();
                st.grabbed_fds = grabbed;
                if count > 0 {
                    notes.push(format!("input_locked={count}_devices"));
                } else {
                    notes.push("input_lock=no_input_group_access".to_owned());
                }
            }
        } else if !st.grabbed_fds.is_empty() {
            Self::release_grabbed_fds(&mut st.grabbed_fds);
            notes.push("input_unlocked".to_owned());
        }

        let summary = if notes.is_empty() {
            "privacy unchanged".to_owned()
        } else {
            notes.join(", ")
        };
        info!(black_screen, lock_physical_input, %summary, "Updated Linux privacy guard");
        Ok(summary)
    }

    fn restore(&self) {
        let mut st = self.state.lock().unwrap();
        if !st.grabbed_fds.is_empty() {
            Self::release_grabbed_fds(&mut st.grabbed_fds);
        }
        if st.dpms_blanked {
            let _ = Self::set_dpms(false);
            st.dpms_blanked = false;
        }
    }
}

impl Drop for LinuxPrivacyGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn linux_privacy_guard_skips_virtual_input_and_restores_on_drop() {
        assert!(!LinuxPrivacyGuard::is_grabbable_physical_evdev(
            "PrismLink Virtual Gamepad",
            Some("0003")
        ));
        assert!(!LinuxPrivacyGuard::is_grabbable_physical_evdev(
            "KWin libei pointer",
            Some("0006")
        ));
        assert!(!LinuxPrivacyGuard::is_grabbable_physical_evdev(
            "Virtual Keyboard",
            Some("0006")
        ));
        assert!(!LinuxPrivacyGuard::is_grabbable_physical_evdev(
            "Power Button",
            Some("0019")
        ));
        assert!(LinuxPrivacyGuard::is_grabbable_physical_evdev(
            "Logitech G Pro Wireless Mouse",
            Some("0003")
        ));

        let guard = LinuxPrivacyGuard::new();
        // Turning everything off is an unconditional no-op without panicking
        let res = guard.set_privacy_mode(false, false).unwrap();
        assert!(!res.is_empty());
        guard.restore();
        drop(guard);
    }
}
