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
    let Ok(launcher_exe) = std::env::current_exe() else {
        return;
    };
    let client_exe = crate::session_ipc::resolve_client_binary();
    let client_exe_abs = if client_exe.is_absolute() {
        client_exe
    } else {
        launcher_exe
            .parent()
            .map(|d| d.join(&client_exe))
            .filter(|p| p.is_file())
            .unwrap_or(client_exe)
    };

    match sync_desktop_entries_in(&data_home, &launcher_exe, &client_exe_abs) {
        Ok(changed) => {
            if changed {
                tracing::info!(
                    data_home = %data_home.display(),
                    "Registered PrismLink user-space icons and Wayland .desktop entries"
                );
                let hicolor_dir = data_home.join("icons").join("hicolor");
                std::thread::spawn(move || {
                    let _ = std::process::Command::new("gtk-update-icon-cache")
                        .args(["-q", "-f", "-t"])
                        .arg(&hicolor_dir)
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .status();
                    let _ = std::process::Command::new("kbuildsycoca6")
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
fn render_desktop_entry(
    name: &str,
    exec_path: &Path,
    icon_path: &Path,
    wm_class: &str,
    no_display: bool,
) -> String {
    let exec_str = exec_path.to_string_lossy().replace('"', "\\\"");
    let icon_str = icon_path.to_string_lossy();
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
    out
}

#[cfg(target_os = "linux")]
pub fn sync_desktop_entries_in(
    data_home: &Path,
    launcher_exe: &Path,
    client_exe: &Path,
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

    // 1. Install SVG & PNG hicolor icons matching all exact case-sensitive Wayland app_ids.
    for (p, bytes) in [
        (primary_svg.clone(), ICON_SVG_BYTES),
        (
            scalable_dir.join("org.prismlink.Launcher.svg"),
            ICON_SVG_BYTES,
        ),
        (
            scalable_dir.join("org.prismlink.Client.svg"),
            ICON_SVG_BYTES,
        ),
        (scalable_dir.join("prismlink-launcher.svg"), ICON_SVG_BYTES),
        (scalable_dir.join("prismlink-client.svg"), ICON_SVG_BYTES),
        (png512_dir.join("prismlink.png"), ICON_PNG_512_BYTES),
        (png128_dir.join("prismlink.png"), ICON_PNG_128_BYTES),
    ] {
        if write_if_changed(&p, bytes)? {
            changed = true;
        }
    }

    // 2. Install exact case-matched `.desktop` entries:
    //    - `org.prismlink.Launcher.desktop` (matches `tauri.conf.json` identifier)
    //    - `prismlink-launcher.desktop`     (matches GTK binary prgname fallback)
    //    - `org.prismlink.Client.desktop`   (matches SDL3 `SDL_SetAppMetadata` app_id)
    //    - `prismlink-client.desktop`       (matches SDL3 binary fallback)
    let entries = [
        (
            "org.prismlink.Launcher.desktop",
            "PrismLink",
            launcher_exe,
            "org.prismlink.Launcher",
            false,
        ),
        (
            "prismlink-launcher.desktop",
            "PrismLink",
            launcher_exe,
            "prismlink-launcher",
            true,
        ),
        (
            "org.prismlink.Client.desktop",
            "PrismLink",
            client_exe,
            "org.prismlink.Client",
            true,
        ),
        (
            "prismlink-client.desktop",
            "PrismLink",
            client_exe,
            "prismlink-client",
            true,
        ),
    ];

    for (filename, name, exe, wm_class, no_display) in entries {
        let content = render_desktop_entry(name, exe, &primary_svg, wm_class, no_display);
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
        let launcher = PathBuf::from("/opt/prismlink/prismlink-launcher");
        let client = PathBuf::from("/opt/prismlink/prismlink-client");

        // First call must write files and report changed = true
        let first = sync_desktop_entries_in(&tmp, &launcher, &client).unwrap();
        assert!(first, "initial registration must report changed=true");

        let launcher_desktop =
            std::fs::read_to_string(tmp.join("applications/org.prismlink.Launcher.desktop"))
                .unwrap();
        assert!(launcher_desktop.contains("StartupWMClass=org.prismlink.Launcher"));
        assert!(launcher_desktop.contains("Exec=\"/opt/prismlink/prismlink-launcher\""));
        assert!(!launcher_desktop.contains("NoDisplay=true"));

        let client_desktop =
            std::fs::read_to_string(tmp.join("applications/org.prismlink.Client.desktop")).unwrap();
        assert!(client_desktop.contains("StartupWMClass=org.prismlink.Client"));
        assert!(client_desktop.contains("NoDisplay=true"));

        assert!(
            tmp.join("icons/hicolor/scalable/apps/prismlink.svg")
                .is_file()
        );
        assert!(
            tmp.join("applications/prismlink-launcher.desktop")
                .is_file()
        );
        assert!(tmp.join("applications/prismlink-client.desktop").is_file());

        // Second call with identical paths MUST be a strict no-op (changed = false)
        let second = sync_desktop_entries_in(&tmp, &launcher, &client).unwrap();
        assert!(!second, "second identical registration must be idempotent");

        // Moving executable path triggers a single update (changed = true)
        let moved = PathBuf::from("/usr/local/bin/prismlink-launcher");
        let third = sync_desktop_entries_in(&tmp, &moved, &client).unwrap();
        assert!(third, "moved executable path must trigger update");

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
