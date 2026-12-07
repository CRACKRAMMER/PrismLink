#[cfg(target_os = "linux")]
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
const ICON_SVG_BYTES: &[u8] = include_bytes!("../../public/favicon.svg");
#[cfg(target_os = "linux")]
const ICON_PNG_512_BYTES: &[u8] = include_bytes!("../icons/icon.png");
#[cfg(target_os = "linux")]
const ICON_PNG_128_BYTES: &[u8] = include_bytes!("../icons/128x128.png");

/// Ensure user-space Linux desktop entries and hicolor icons are installed so KDE Plasma 6 / GNOME
/// Wayland resolve the exact `app_id` icon instead of falling back to the generic Wayland "W".
///
/// - Strictly user-space (`$XDG_DATA_HOME` or `~/.local/share`), zero `sudo`.
/// - Strictly idempotent: compares exact file contents and only writes / refreshes KDE caches
///   when a file is created or changed (e.g., first launch or executable path moved).
#[cfg(target_os = "linux")]
pub fn ensure_linux_desktop_integration() {
    let Some(data_home) = xdg_data_home() else {
        return;
    };
    let Ok(app_exe) = std::env::current_exe() else {
        return;
    };

    match sync_desktop_entries_in(&data_home, &app_exe) {
        Ok(changed) => {
            if changed {
                tracing::info!(
                    data_home = %data_home.display(),
                    "Registered PrismLink user-space icons and Wayland .desktop entries"
                );
                let hicolor_dir = data_home.join("icons").join("hicolor");
                std::thread::spawn(move || {
                    let gtk_cache =
                        if std::path::Path::new("/usr/bin/gtk-update-icon-cache").exists() {
                            "/usr/bin/gtk-update-icon-cache"
                        } else {
                            "gtk-update-icon-cache"
                        };
                    let _ = std::process::Command::new(gtk_cache)
                        .args(["-q", "-f", "-t"])
                        .arg(&hicolor_dir)
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .status();
                    let kbuild = if std::path::Path::new("/usr/bin/kbuildsycoca6").exists() {
                        "/usr/bin/kbuildsycoca6"
                    } else {
                        "kbuildsycoca6"
                    };
                    let _ = std::process::Command::new(kbuild)
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .status();
                });
            }
        }
        Err(e) => {
            tracing::debug!(error = %e, "Skipped optional Linux desktop icon integration");
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub fn ensure_linux_desktop_integration() {}

#[cfg(target_os = "linux")]
fn xdg_data_home() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return Some(PathBuf::from(xdg));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share"))
}

#[cfg(target_os = "linux")]
fn write_if_changed(path: &Path, desired: &[u8]) -> std::io::Result<bool> {
    if let Ok(existing) = std::fs::read(path)
        && existing == desired
    {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, desired)?;
    Ok(true)
}

#[cfg(target_os = "linux")]
fn escape_desktop_exec_arg(raw: &str) -> std::io::Result<String> {
    if raw.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "desktop entry executable path contains control characters",
        ));
    }
    let mut out = String::with_capacity(raw.len() + 8);
    for ch in raw.chars() {
        match ch {
            '\\' | '"' | '`' | '$' => {
                out.push('\\');
                out.push(ch);
            }
            '%' => out.push_str("%%"),
            other => out.push(other),
        }
    }
    Ok(out)
}

#[cfg(target_os = "linux")]
fn render_desktop_entry(
    name: &str,
    exec_path: &Path,
    icon_path: &Path,
    wm_class: &str,
    no_display: bool,
) -> std::io::Result<String> {
    let exec_str = escape_desktop_exec_arg(&exec_path.to_string_lossy())?;
    let icon_str = icon_path.to_string_lossy();
    if icon_str.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "desktop entry icon path contains control characters",
        ));
    }
    let mut out = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name={name}\n\
         Comment=Low-latency remote desktop and game streaming\n\
         Exec=\"{exec_str}\"\n\
         Icon={icon_str}\n\
         StartupWMClass={wm_class}\n\
         Terminal=false\n\
         Categories=Network;RemoteAccess;\n"
    );
    if no_display {
        out.push_str("NoDisplay=true\n");
    }
    Ok(out)
}

#[cfg(target_os = "linux")]
pub fn sync_desktop_entries_in(data_home: &Path, app_exe: &Path) -> std::io::Result<bool> {
    let system_desktop = Path::new("/usr/share/applications/com.crackrammer.prismlink.desktop");
    sync_desktop_entries_with_system_check(data_home, app_exe, system_desktop)
}

#[cfg(target_os = "linux")]
fn sync_desktop_entries_with_system_check(
    data_home: &Path,
    app_exe: &Path,
    system_desktop: &Path,
) -> std::io::Result<bool> {
    let scalable_dir = data_home
        .join("icons")
        .join("hicolor")
        .join("scalable")
        .join("apps");
    let png512_dir = data_home
        .join("icons")
        .join("hicolor")
        .join("512x512")
        .join("apps");
    let png128_dir = data_home
        .join("icons")
        .join("hicolor")
        .join("128x128")
        .join("apps");
    let apps_dir = data_home.join("applications");

    let primary_svg = scalable_dir.join("prismlink.svg");
    let mut changed = false;

    // 1. Install SVG & PNG hicolor icons matching our unified Wayland app_id.
    for (p, bytes) in [
        (primary_svg.clone(), ICON_SVG_BYTES),
        (
            scalable_dir.join("com.crackrammer.prismlink.svg"),
            ICON_SVG_BYTES,
        ),
        (png512_dir.join("prismlink.png"), ICON_PNG_512_BYTES),
        (
            png512_dir.join("com.crackrammer.prismlink.png"),
            ICON_PNG_512_BYTES,
        ),
        (png128_dir.join("prismlink.png"), ICON_PNG_128_BYTES),
        (
            png128_dir.join("com.crackrammer.prismlink.png"),
            ICON_PNG_128_BYTES,
        ),
    ] {
        if write_if_changed(&p, bytes)? {
            changed = true;
        }
    }

    // Remove legacy pre-rename user desktop entry/icon if present to avoid duplicate launcher items.
    for legacy in [
        apps_dir.join("org.prismlink.PrismLink.desktop"),
        scalable_dir.join("org.prismlink.PrismLink.svg"),
    ] {
        if legacy.exists() && std::fs::remove_file(&legacy).is_ok() {
            changed = true;
        }
    }

    // CRITICAL FOR KDE PLASMA 6 KWin SECURITY POLICY:
    // KWin ONLY honors `X-KDE-Wayland-Interfaces` (prompt-free ScreenCast + KWin Virtual Display)
    // and `X-KDE-DBUS-Restricted-Interfaces` (EIS RemoteDesktop) from system-level
    // `/usr/share/applications/*.desktop`. If a user-local copy exists in
    // `~/.local/share/applications/com.crackrammer.prismlink.desktop`, XDG/KService precedence
    // shadows the system entry and strips KWin's restricted interface grant!
    let system_installed = system_desktop.is_file()
        && matches!(
            app_exe.to_str(),
            Some("/usr/bin/prismlink") | Some("/usr/local/bin/prismlink")
        );
    if system_installed {
        for shadowing in [
            apps_dir.join("com.crackrammer.prismlink.desktop"),
            apps_dir.join("prismlink.desktop"),
        ] {
            if shadowing.exists() && std::fs::remove_file(&shadowing).is_ok() {
                changed = true;
            }
        }
        return Ok(changed);
    }

    // 2. For portable/uninstalled runs (dev builds, AppImage), install exact case-matched
    //    user-space `.desktop` entries so Wayland resolves the taskbar/launcher icon cleanly.
    let entries = [
        (
            "com.crackrammer.prismlink.desktop",
            "PrismLink",
            app_exe,
            "com.crackrammer.prismlink",
            false,
        ),
        ("prismlink.desktop", "PrismLink", app_exe, "prismlink", true),
    ];

    for (filename, name, exe, wm_class, no_display) in entries {
        let content = render_desktop_entry(name, exe, &primary_svg, wm_class, no_display)?;
        if write_if_changed(&apps_dir.join(filename), content.as_bytes())? {
            changed = true;
        }
    }

    Ok(changed)
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn desktop_integration_writes_case_matched_entries_and_is_idempotent() {
        let tmp =
            std::env::temp_dir().join(format!("prismlink-desktop-int-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let app_exe = PathBuf::from("/opt/prismlink/prismlink");
        let missing_sys = tmp.join("nonexistent-system.desktop");

        // First call (portable / uninstalled) must write files and report changed = true
        let first = sync_desktop_entries_with_system_check(&tmp, &app_exe, &missing_sys).unwrap();
        assert!(first, "initial registration must report changed=true");

        let desktop =
            std::fs::read_to_string(tmp.join("applications/com.crackrammer.prismlink.desktop"))
                .unwrap();
        assert!(desktop.contains("StartupWMClass=com.crackrammer.prismlink"));
        assert!(desktop.contains("Exec=\"/opt/prismlink/prismlink\""));
        assert!(!desktop.contains("NoDisplay=true"));

        assert!(
            tmp.join("icons/hicolor/scalable/apps/prismlink.svg")
                .is_file()
        );
        assert!(tmp.join("applications/prismlink.desktop").is_file());

        // Second call with identical paths MUST be a strict no-op (changed = false)
        let second = sync_desktop_entries_with_system_check(&tmp, &app_exe, &missing_sys).unwrap();
        assert!(!second, "second identical registration must be idempotent");

        // Moving executable path triggers a single update (changed = true)
        let moved = PathBuf::from("/usr/local/bin/prismlink");
        let third = sync_desktop_entries_with_system_check(&tmp, &moved, &missing_sys).unwrap();
        assert!(third, "moved executable path must trigger update");

        // When system-level `/usr/share/applications/com.crackrammer.prismlink.desktop` is installed
        // and we run `/usr/bin/prismlink`, any shadowing user `.desktop` MUST be removed so KWin
        // retains restricted Wayland/EIS interface permissions!
        let fake_sys = tmp.join("system-com.crackrammer.prismlink.desktop");
        std::fs::write(&fake_sys, "[Desktop Entry]\nName=PrismLink\n").unwrap();
        let sys_cleaned = sync_desktop_entries_with_system_check(
            &tmp,
            Path::new("/usr/bin/prismlink"),
            &fake_sys,
        )
        .unwrap();
        assert!(sys_cleaned, "shadowing user .desktop must be removed");
        assert!(
            !tmp.join("applications/com.crackrammer.prismlink.desktop")
                .exists()
        );
        assert!(!tmp.join("applications/prismlink.desktop").exists());

        // Reject newline/control-char injection and escape `%` / `$` in Exec (R2-M2)
        let injected = PathBuf::from("/tmp/evil\nExec=/bin/sh");
        assert!(
            render_desktop_entry("PrismLink", &injected, Path::new("/tmp/i.svg"), "x", false)
                .is_err()
        );
        let special = PathBuf::from("/tmp/100%$HOME/prismlink");
        let rendered =
            render_desktop_entry("PrismLink", &special, Path::new("/tmp/i.svg"), "x", false)
                .unwrap();
        assert!(rendered.contains("Exec=\"/tmp/100%%\\$HOME/prismlink\""));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
