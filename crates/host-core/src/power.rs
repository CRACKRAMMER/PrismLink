#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use std::process::Command;

use prismlink_protocol::proto::RemotePowerAction;
use tracing::info;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use tracing::warn;

/// RAII guard that mutes the Host's default speakers upon stream start and
/// **precisely restores the original mute state** on disconnect/drop (Guardrail #4).
pub struct HostSpeakerMuteGuard {
    was_originally_muted: bool,
    applied: bool,
}

impl HostSpeakerMuteGuard {
    pub fn engage() -> Self {
        let was_muted = query_default_speaker_muted().unwrap_or(false);
        let applied = if !was_muted {
            set_default_speaker_muted(true)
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

    pub fn set_muted_live(&mut self, muted: bool) {
        if muted {
            if !self.applied && !self.was_originally_muted {
                self.applied = set_default_speaker_muted(true);
            }
        } else if self.applied {
            let _ = set_default_speaker_muted(self.was_originally_muted);
            self.applied = false;
        }
    }

    pub fn restore(mut self) {
        self.restore_inner();
    }

    fn restore_inner(&mut self) {
        if self.applied {
            let ok = set_default_speaker_muted(self.was_originally_muted);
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

/// Prefer trusted absolute OS binary paths before falling back to `PATH` (L-3).
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
fn resolve_system_bin(candidates: &[&str], fallback: &str) -> std::ffi::OsString {
    for path in candidates {
        if std::path::Path::new(path).is_file() {
            return std::ffi::OsString::from(path);
        }
    }
    std::ffi::OsString::from(fallback)
}

fn query_default_speaker_muted() -> Option<bool> {
    #[cfg(target_os = "linux")]
    {
        query_linux_default_sink_muted()
    }
    #[cfg(target_os = "macos")]
    {
        let out = Command::new(resolve_system_bin(&["/usr/bin/osascript"], "osascript"))
            .args(["-e", "output muted of (get volume settings)"])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        Some(
            String::from_utf8_lossy(&out.stdout)
                .trim()
                .eq_ignore_ascii_case("true"),
        )
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let script = r#"Add-Type -TypeDefinition 'using System;using System.Runtime.InteropServices;[Guid("5CDF2C82-841E-4546-9722-0CF74078229A"),InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]interface IAudioEndpointVolume{int a();int b();int c();int d();int e();int f();int g();int h();int i();int j();int k();int SetMute([MarshalAs(UnmanagedType.Bool)]bool b,Guid g);int GetMute(out bool b);}[Guid("D666063F-1587-4E43-81F1-B948E807363F"),InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]interface IMMDevice{int Activate(ref Guid id,int clsCtx,IntPtr p,out IAudioEndpointVolume v);}[Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"),InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]interface IMMDeviceEnumerator{int a();int GetDefaultAudioEndpoint(int f,int r,out IMMDevice d);}[ComImport,Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")]class MMDE{}public class Vol{public static bool IsMuted(){var e=(IMMDeviceEnumerator)(new MMDE());IMMDevice d;e.GetDefaultAudioEndpoint(0,1,out d);var g=typeof(IAudioEndpointVolume).GUID;IAudioEndpointVolume v;d.Activate(ref g,23,IntPtr.Zero,out v);bool m;v.GetMute(out m);return m;}}';[Vol]::IsMuted()"#;
        let out = Command::new(resolve_system_bin(
            &[r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"],
            "powershell.exe",
        ))
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
        if !out.status.success() {
            return None;
        }
        Some(
            String::from_utf8_lossy(&out.stdout)
                .trim()
                .eq_ignore_ascii_case("true"),
        )
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

fn set_default_speaker_muted(muted: bool) -> bool {
    #[cfg(target_os = "linux")]
    {
        set_linux_default_sink_muted(muted)
    }
    #[cfg(target_os = "macos")]
    {
        let expr = if muted {
            "set volume output muted true"
        } else {
            "set volume output muted false"
        };
        Command::new(resolve_system_bin(&["/usr/bin/osascript"], "osascript"))
            .args(["-e", expr])
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let flag = if muted { "$true" } else { "$false" };
        let script = format!(
            r#"Add-Type -TypeDefinition 'using System;using System.Runtime.InteropServices;[Guid("5CDF2C82-841E-4546-9722-0CF74078229A"),InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]interface IAudioEndpointVolume{{int a();int b();int c();int d();int e();int f();int g();int h();int i();int j();int k();int SetMute([MarshalAs(UnmanagedType.Bool)]bool b,Guid g);int GetMute(out bool b);}}[Guid("D666063F-1587-4E43-81F1-B948E807363F"),InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]interface IMMDevice{{int Activate(ref Guid id,int clsCtx,IntPtr p,out IAudioEndpointVolume v);}}[Guid("A95664D2-9614-4F35-A746-DE8DB63617E6"),InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]interface IMMDeviceEnumerator{{int a();int GetDefaultAudioEndpoint(int f,int r,out IMMDevice d);}}[ComImport,Guid("BCDE0395-E52F-467C-8E3D-C4579291692E")]class MMDE{{}}public class Vol{{public static void SetMuted(bool m){{var e=(IMMDeviceEnumerator)(new MMDE());IMMDevice d;e.GetDefaultAudioEndpoint(0,1,out d);var g=typeof(IAudioEndpointVolume).GUID;IAudioEndpointVolume v;d.Activate(ref g,23,IntPtr.Zero,out v);v.SetMute(m,Guid.Empty);}}}}';[Vol]::SetMuted({flag})"#
        );
        Command::new(resolve_system_bin(
            &[r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe"],
            "powershell.exe",
        ))
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .is_ok_and(|s| s.success())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        let _ = muted;
        false
    }
}

#[cfg(target_os = "linux")]
fn query_linux_default_sink_muted() -> Option<bool> {
    if let Ok(out) = Command::new(resolve_system_bin(
        &["/usr/bin/wpctl", "/bin/wpctl"],
        "wpctl",
    ))
    .args(["get-volume", "@DEFAULT_AUDIO_SINK@"])
    .output()
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout);
        return Some(text.contains("[MUTED]"));
    }
    if let Ok(out) = Command::new(resolve_system_bin(
        &["/usr/bin/pactl", "/bin/pactl"],
        "pactl",
    ))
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
    if let Ok(st) = Command::new(resolve_system_bin(
        &["/usr/bin/wpctl", "/bin/wpctl"],
        "wpctl",
    ))
    .args(["set-mute", "@DEFAULT_AUDIO_SINK@", val])
    .status()
        && st.success()
    {
        return true;
    }
    if let Ok(st) = Command::new(resolve_system_bin(
        &["/usr/bin/pactl", "/bin/pactl"],
        "pactl",
    ))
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
        if let Ok(st) = Command::new(resolve_system_bin(
            &["/usr/bin/loginctl", "/bin/loginctl"],
            "loginctl",
        ))
        .arg("lock-session")
        .status()
            && st.success()
        {
            return Ok(());
        }
        if let Ok(st) = Command::new(resolve_system_bin(&["/usr/bin/qdbus6"], "qdbus6"))
            .args(["org.freedesktop.ScreenSaver", "/ScreenSaver", "Lock"])
            .status()
            && st.success()
        {
            return Ok(());
        }
        if let Ok(st) = Command::new(resolve_system_bin(
            &["/usr/bin/dbus-send", "/bin/dbus-send"],
            "dbus-send",
        ))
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
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        Err("session lock is handled by platform host binder on this OS".to_owned())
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
            let res = Command::new(resolve_system_bin(
                &["/usr/bin/systemctl", "/bin/systemctl"],
                "systemctl",
            ))
            .arg("suspend")
            .status();
            #[cfg(target_os = "windows")]
            let res = Command::new(resolve_system_bin(
                &[r"C:\Windows\System32\rundll32.exe"],
                "rundll32.exe",
            ))
            .args(["powrprof.dll,SetSuspendState", "0,1,0"])
            .status();
            #[cfg(target_os = "macos")]
            let res = Command::new(resolve_system_bin(&["/usr/bin/pmset"], "pmset"))
                .arg("sleepnow")
                .status();
            #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
            let res: Result<std::process::ExitStatus, std::io::Error> = Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "unsupported on this OS",
            ));
            match res {
                Ok(st) if st.success() => (true, "host sleep initiated".to_owned()),
                Ok(st) => (false, format!("sleep command exited {st}")),
                Err(e) => (false, format!("sleep command failed: {e}")),
            }
        }
        RemotePowerAction::Restart => {
            #[cfg(target_os = "linux")]
            let res = Command::new(resolve_system_bin(
                &["/usr/bin/systemctl", "/bin/systemctl"],
                "systemctl",
            ))
            .arg("reboot")
            .status();
            #[cfg(target_os = "windows")]
            let res = Command::new(resolve_system_bin(
                &[r"C:\Windows\System32\shutdown.exe"],
                "shutdown",
            ))
            .args(["/r", "/t", "2"])
            .status();
            #[cfg(target_os = "macos")]
            let res = Command::new(resolve_system_bin(&["/usr/bin/osascript"], "osascript"))
                .args(["-e", "tell app \"System Events\" to restart"])
                .status();
            #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
            let res: Result<std::process::ExitStatus, std::io::Error> = Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "unsupported on this OS",
            ));
            match res {
                Ok(st) if st.success() => (true, "host restart initiated".to_owned()),
                Ok(st) => (false, format!("restart command exited {st}")),
                Err(e) => (false, format!("restart command failed: {e}")),
            }
        }
        RemotePowerAction::Shutdown => {
            #[cfg(target_os = "linux")]
            let res = Command::new(resolve_system_bin(
                &["/usr/bin/systemctl", "/bin/systemctl"],
                "systemctl",
            ))
            .arg("poweroff")
            .status();
            #[cfg(target_os = "windows")]
            let res = Command::new(resolve_system_bin(
                &[r"C:\Windows\System32\shutdown.exe"],
                "shutdown",
            ))
            .args(["/s", "/t", "2"])
            .status();
            #[cfg(target_os = "macos")]
            let res = Command::new(resolve_system_bin(&["/usr/bin/osascript"], "osascript"))
                .args(["-e", "tell app \"System Events\" to shut down"])
                .status();
            #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
            let res: Result<std::process::ExitStatus, std::io::Error> = Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "unsupported on this OS",
            ));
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
        let exec_line = format_linux_autostart_exec(&exe, start_minimized_tray);
        let desktop = format!(
            "[Desktop Entry]\nType=Application\nName=PrismLink Host\nExec={exec_line}\nX-GNOME-Autostart-enabled=true\nTerminal=false\n"
        );
        if let Some(parent) = autostart_file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = std::fs::write(&autostart_file, desktop) {
            warn!(error = %e, "Failed writing autostart desktop entry");
        }
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let reg = resolve_system_bin(&[r"C:\Windows\System32\reg.exe"], "reg.exe");
        let run_key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        if !enabled {
            let _ = Command::new(&reg)
                .args(["delete", run_key, "/v", "PrismLinkHost", "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .status();
            return;
        }
        let exe = std::env::current_exe()
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "prismlink-host.exe".to_owned());
        let val = format_windows_autostart_cmd(&exe, start_minimized_tray);
        if let Err(e) = Command::new(&reg)
            .args([
                "add",
                run_key,
                "/v",
                "PrismLinkHost",
                "/t",
                "REG_SZ",
                "/d",
                &val,
                "/f",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
        {
            warn!(error = %e, "Failed updating Windows HKCU Run autostart key");
        }
    }
    #[cfg(target_os = "macos")]
    {
        let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) else {
            return;
        };
        let plist = home
            .join("Library/LaunchAgents")
            .join("com.crackrammer.prismlink.host.plist");
        let legacy_plist = home
            .join("Library/LaunchAgents")
            .join("org.prismlink.host.plist");
        if !enabled {
            let _ = std::fs::remove_file(&plist);
            let _ = std::fs::remove_file(&legacy_plist);
            return;
        }
        let _ = std::fs::remove_file(&legacy_plist);
        let exe_raw = std::env::current_exe()
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/Applications/PrismLink.app/Contents/MacOS/prismlink".to_owned());
        let exe = xml_escape(&exe_raw);
        let host_subcommand = if exe_raw.ends_with("prismlink-host") {
            ""
        } else {
            "\n        <string>host</string>"
        };
        let extra_arg = if start_minimized_tray {
            ""
        } else {
            "\n        <string>--no-tray</string>"
        };
        let content = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
             <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
             <plist version=\"1.0\">\n\
             <dict>\n\
               <key>Label</key><string>com.crackrammer.prismlink.host</string>\n\
               <key>ProgramArguments</key>\n\
               <array>\n\
                 <string>{exe}</string>{host_subcommand}{extra_arg}\n\
               </array>\n\
               <key>RunAtLoad</key><true/>\n\
               <key>KeepAlive</key><false/>\n\
             </dict>\n\
             </plist>\n"
        );
        if let Some(parent) = plist.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(e) = std::fs::write(&plist, content) {
            warn!(error = %e, "Failed writing macOS LaunchAgent plist");
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = (enabled, start_minimized_tray);
    }
}

/// Returns true if `exe` points to a standalone `prismlink-host(.exe)` binary rather than
/// the unified `prismlink(.exe)` binary that requires the `host` subcommand.
fn is_standalone_host_binary(exe: &str) -> bool {
    let fname = exe
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(exe)
        .to_ascii_lowercase();
    fname == "prismlink-host" || fname == "prismlink-host.exe"
}

/// Format Linux XDG autostart `Exec=` value, automatically inserting `host` for unified `prismlink` binaries.
pub fn format_linux_autostart_exec(exe: &str, start_minimized_tray: bool) -> String {
    let escaped_exe = exe.replace('\\', "\\\\").replace('"', "\\\"");
    let subcmd = if is_standalone_host_binary(exe) {
        ""
    } else {
        " host"
    };
    let tray_flag = if start_minimized_tray {
        ""
    } else {
        " --no-tray"
    };
    format!("\"{escaped_exe}\"{subcmd}{tray_flag}")
}

/// Format Windows HKCU Run autostart command line, automatically inserting `host` for unified `prismlink.exe`.
pub fn format_windows_autostart_cmd(exe: &str, start_minimized_tray: bool) -> String {
    let subcmd = if is_standalone_host_binary(exe) {
        ""
    } else {
        " host"
    };
    let tray_flag = if start_minimized_tray {
        ""
    } else {
        " --no-tray"
    };
    format!("\"{exe}\"{subcmd}{tray_flag}")
}

/// Escape XML special characters before embedding paths into macOS LaunchAgent plists (L-3).
pub fn xml_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remote_power_dry_run_validates_actions_safely() {
        for act in [
            RemotePowerAction::Lock,
            RemotePowerAction::Sleep,
            RemotePowerAction::Restart,
            RemotePowerAction::Shutdown,
        ] {
            let (ok, msg) = execute_remote_power_action(act, true);
            assert!(ok, "dry_run must accept {act:?}: {msg}");
            assert!(msg.contains("dry_run"));
        }
        let (ok, _) = execute_remote_power_action(RemotePowerAction::Unspecified, false);
        assert!(!ok, "Unspecified remote power action must be rejected");
        assert_eq!(
            xml_escape(r#"/Users/O'Brien & <Team>/"PrismLink""#),
            "/Users/O&apos;Brien &amp; &lt;Team&gt;/&quot;PrismLink&quot;"
        );
    }

    #[test]
    fn autostart_commands_insert_host_subcommand_for_unified_binary() {
        assert_eq!(
            format_linux_autostart_exec("/usr/bin/prismlink", true),
            "\"/usr/bin/prismlink\" host"
        );
        assert_eq!(
            format_linux_autostart_exec("/usr/bin/prismlink", false),
            "\"/usr/bin/prismlink\" host --no-tray"
        );
        assert_eq!(
            format_linux_autostart_exec("/usr/bin/prismlink-host", true),
            "\"/usr/bin/prismlink-host\""
        );
        assert_eq!(
            format_windows_autostart_cmd(r"C:\Program Files\PrismLink\prismlink.exe", true),
            "\"C:\\Program Files\\PrismLink\\prismlink.exe\" host"
        );
        assert_eq!(
            format_windows_autostart_cmd(r"C:\Program Files\PrismLink\prismlink.exe", false),
            "\"C:\\Program Files\\PrismLink\\prismlink.exe\" host --no-tray"
        );
        assert_eq!(
            format_windows_autostart_cmd(r"C:\Program Files\PrismLink\prismlink-host.exe", true),
            "\"C:\\Program Files\\PrismLink\\prismlink-host.exe\""
        );
    }
}
