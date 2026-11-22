use std::process::Command;

use prismlink_protocol::proto::RemotePowerAction;
use tracing::{info, warn};

/// RAII guard that mutes the Host's default speakers upon stream start and
/// **precisely restores the original mute state** on disconnect/drop (Guardrail #4).
pub struct HostSpeakerMuteGuard {
    was_originally_muted: bool,
    applied: bool,
}

impl HostSpeakerMuteGuard {
    pub fn engage() -> Self {
        #[cfg(target_os = "linux")]
        {
            let was_muted = query_linux_default_sink_muted().unwrap_or(false);
            let applied = if !was_muted {
                set_linux_default_sink_muted(true)
            } else {
                false
            };
            info!(
                was_originally_muted = was_muted,
                applied, "Host speaker mute guard engaged"
            );
            Self {
                was_originally_muted: was_muted,
                applied,
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            Self {
                was_originally_muted: false,
                applied: false,
            }
        }
    }

    pub fn set_muted_live(&mut self, muted: bool) {
        #[cfg(target_os = "linux")]
        {
            if muted {
                if !self.applied && !self.was_originally_muted {
                    self.applied = set_linux_default_sink_muted(true);
                }
            } else if self.applied {
                let _ = set_linux_default_sink_muted(self.was_originally_muted);
                self.applied = false;
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = muted;
        }
    }

    pub fn restore(mut self) {
        self.restore_inner();
    }

    fn restore_inner(&mut self) {
        #[cfg(target_os = "linux")]
        if self.applied {
            let ok = set_linux_default_sink_muted(self.was_originally_muted);
            info!(
                restored_muted = self.was_originally_muted,
                ok, "Host speaker mute guard restored original state"
            );
            self.applied = false;
        }
    }
}

impl Drop for HostSpeakerMuteGuard {
    fn drop(&mut self) {
        self.restore_inner();
    }
}

#[cfg(target_os = "linux")]
fn query_linux_default_sink_muted() -> Option<bool> {
    if let Ok(out) = Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
        .output()
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        return Some(text.contains("[MUTED]"));
    }
    if let Ok(out) = Command::new("pactl")
        .args(["get-sink-mute", "@DEFAULT_SINK@"])
        .output()
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout).to_ascii_lowercase();
        return Some(text.contains("yes"));
    }
    None
}

#[cfg(target_os = "linux")]
fn set_linux_default_sink_muted(muted: bool) -> bool {
    let val = if muted { "1" } else { "0" };
    if let Ok(st) = Command::new("wpctl")
        .args(["set-mute", "@DEFAULT_AUDIO_SINK@", val])
        .status()
        && st.success()
    {
        return true;
    }
    if let Ok(st) = Command::new("pactl")
        .args(["set-sink-mute", "@DEFAULT_SINK@", val])
        .status()
        && st.success()
    {
        return true;
    }
    false
}

/// Lock the active desktop session (used by both `lock_on_disconnect` and remote Lock action).
pub fn lock_host_session() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(st) = Command::new("loginctl").arg("lock-session").status()
            && st.success()
        {
            return Ok(());
        }
        if let Ok(st) = Command::new("qdbus6")
            .args(["org.freedesktop.ScreenSaver", "/ScreenSaver", "Lock"])
            .status()
            && st.success()
        {
            return Ok(());
        }
        if let Ok(st) = Command::new("dbus-send")
            .args([
                "--session",
                "--type=method_call",
                "--dest=org.freedesktop.ScreenSaver",
                "/ScreenSaver",
                "org.freedesktop.ScreenSaver.Lock",
            ])
            .status()
            && st.success()
        {
            return Ok(());
        }
        Err("could not invoke loginctl or ScreenSaver.Lock".to_owned())
    }
    #[cfg(target_os = "windows")]
    {
        let st = Command::new("rundll32.exe")
            .args(["user32.dll,LockWorkStation"])
            .status()
            .map_err(|e| e.to_string())?;
        if st.success() {
            Ok(())
        } else {
            Err("LockWorkStation failed".to_owned())
        }
    }
    #[cfg(target_os = "macos")]
    {
        let st = Command::new("pmset")
            .arg("displaysleepnow")
            .status()
            .map_err(|e| e.to_string())?;
        if st.success() {
            Ok(())
        } else {
            Err("pmset displaysleepnow failed".to_owned())
        }
    }
}

/// Execute a remote power action (Lock / Sleep / Restart / Shutdown).
/// When `dry_run` is true, validates the action cleanly without invoking destructive OS shutdown.
pub fn execute_remote_power_action(action: RemotePowerAction, dry_run: bool) -> (bool, String) {
    if dry_run {
        info!(?action, "Remote power action validated in dry_run mode");
        return (true, format!("dry_run accepted: {action:?}"));
    }
    match action {
        RemotePowerAction::Lock => match lock_host_session() {
            Ok(()) => (true, "session locked".to_owned()),
            Err(e) => (false, e),
        },
        RemotePowerAction::Sleep => {
            #[cfg(target_os = "linux")]
            let res = Command::new("systemctl").arg("suspend").status();
            #[cfg(target_os = "windows")]
            let res = Command::new("rundll32.exe")
                .args(["powrprof.dll,SetSuspendState", "0,1,0"])
                .status();
            #[cfg(target_os = "macos")]
            let res = Command::new("pmset").arg("sleepnow").status();
            match res {
                Ok(st) if st.success() => (true, "host sleep initiated".to_owned()),
                Ok(st) => (false, format!("sleep command exited {st}")),
                Err(e) => (false, format!("sleep command failed: {e}")),
            }
        }
        RemotePowerAction::Restart => {
            #[cfg(target_os = "linux")]
            let res = Command::new("systemctl").arg("reboot").status();
            #[cfg(target_os = "windows")]
            let res = Command::new("shutdown").args(["/r", "/t", "2"]).status();
            #[cfg(target_os = "macos")]
            let res = Command::new("osascript")
                .args(["-e", "tell app \"System Events\" to restart"])
                .status();
            match res {
                Ok(st) if st.success() => (true, "host restart initiated".to_owned()),
                Ok(st) => (false, format!("restart command exited {st}")),
                Err(e) => (false, format!("restart command failed: {e}")),
            }
        }
        RemotePowerAction::Shutdown => {
            #[cfg(target_os = "linux")]
            let res = Command::new("systemctl").arg("poweroff").status();
            #[cfg(target_os = "windows")]
            let res = Command::new("shutdown").args(["/s", "/t", "2"]).status();
            #[cfg(target_os = "macos")]
            let res = Command::new("osascript")
                .args(["-e", "tell app \"System Events\" to shut down"])
                .status();
            match res {
                Ok(st) if st.success() => (true, "host shutdown initiated".to_owned()),
                Ok(st) => (false, format!("shutdown command exited {st}")),
                Err(e) => (false, format!("shutdown command failed: {e}")),
            }
        }
        RemotePowerAction::Unspecified => (false, "unspecified power action".to_owned()),
    }
}

/// Sync user-level autostart entry (`~/.config/autostart/prismlink-host.desktop` on Linux, zero sudo).
pub fn sync_host_autostart(enabled: bool, start_minimized_tray: bool) {
    #[cfg(target_os = "linux")]
    {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME").map(|h| std::path::PathBuf::from(h).join(".config"))
            });
        let Some(cfg_dir) = base else {
            return;
        };
        let autostart_file = cfg_dir.join("autostart").join("prismlink-host.desktop");
        if !enabled {
            let _ = std::fs::remove_file(&autostart_file);
            return;
        }
        let exe = std::env::current_exe()
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "prismlink-host".to_owned());
        let tray_flag = if start_minimized_tray {
            ""
        } else {
            " --no-tray"
        };
        let desktop = format!(
            "[Desktop Entry]\nType=Application\nName=PrismLink Host\nExec={exe}{tray_flag}\nX-GNOME-Autostart-enabled=true\nTerminal=false\n"
        );
        if let Some(parent) = autostart_file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = std::fs::write(&autostart_file, desktop) {
            warn!(error = %e, "Failed writing autostart desktop entry");
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (enabled, start_minimized_tray);
    }
}
