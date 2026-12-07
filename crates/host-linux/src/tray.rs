use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ksni::menu::{CheckmarkItem, MenuItem, StandardItem, SubMenu};
use ksni::{Icon, ToolTip, Tray, TrayMethods};
use prismlink_host_core::{ActiveSessionInfo, AdminSettingsPatch, HostAdminHandle};
use tokio::runtime::Handle as TokioHandle;
use tracing::{debug, info, warn};

/// Shared lock file path held by the PrismLink desktop GUI (`prismlink`) while its own
/// Tauri tray icon is registered, ensuring Linux desktops always show exactly one tray icon.
pub(crate) fn gui_tray_lock_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir).join("prismlink-gui-tray.lock");
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".cache")
            .join("prismlink")
            .join("prismlink-gui-tray.lock");
    }
    // SAFETY: `geteuid()` is always safe to call on Unix.
    let uid = unsafe { libc::geteuid() };
    std::env::temp_dir().join(format!("prismlink-gui-tray-{uid}.lock"))
}

/// Probe whether the PrismLink desktop GUI currently holds the exclusive tray lock.
pub(crate) fn is_gui_tray_active_at(path: &Path) -> bool {
    use std::os::unix::fs::OpenOptionsExt;

    let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
    else {
        return false;
    };
    let fd = file.as_raw_fd();
    // SAFETY: `fd` is a valid open file descriptor owned by `file` for the duration of the call.
    let rc = unsafe { libc::flock(fd, libc::LOCK_EX | libc::LOCK_NB) };
    if rc == 0 {
        // SAFETY: `fd` is still open and we just acquired the exclusive lock on it.
        unsafe {
            libc::flock(fd, libc::LOCK_UN);
        }
        false
    } else {
        std::io::Error::last_os_error().kind() == std::io::ErrorKind::WouldBlock
    }
}

fn is_gui_tray_active() -> bool {
    is_gui_tray_active_at(&gui_tray_lock_path())
}

/// Cached snapshot rendered inside the KDE/GNOME StatusNotifierItem tray without blocking D-Bus.
#[derive(Debug, Clone)]
struct TraySnapshot {
    host_name: String,
    active_sessions: Vec<ActiveSessionInfo>,
    web_peers: usize,
    web_enabled: bool,
    web_port: u16,
    virtual_display_supported: bool,
    virtual_display_active: bool,
    active_pin: Option<String>,
}

struct PrismLinkLinuxTray {
    admin: HostAdminHandle,
    rt: TokioHandle,
    snap: TraySnapshot,
}

impl PrismLinkLinuxTray {
    fn open_url(url: &str) {
        if let Err(e) = Command::new("xdg-open").arg(url).spawn() {
            warn!(error = %e, %url, "Failed to launch default browser via xdg-open");
        }
    }

    /// Open the unified `prismlink` desktop workbench when running from the unified binary;
    /// falls back to opening the local web admin console if running standalone `prismlink-host`.
    fn open_desktop_app_or_admin(&self, admin_anchor: Option<&str>) {
        let unified_exe = std::env::current_exe().ok().filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| name == "prismlink")
        });
        if let Some(exe) = unified_exe {
            match Command::new(&exe)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
            {
                Ok(_) => return,
                Err(e) => {
                    warn!(error = %e, exe = %exe.display(), "Failed to launch PrismLink GUI; falling back to /admin");
                }
            }
        }
        let url = self.admin.build_tray_admin_url(admin_anchor);
        Self::open_url(&url);
    }
}

impl Tray for PrismLinkLinuxTray {
    fn id(&self) -> String {
        "com.crackrammer.prismlink".to_owned()
    }

    fn title(&self) -> String {
        format!("PrismLink ({})", self.snap.host_name)
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        let total_clients = self.snap.active_sessions.len() + self.snap.web_peers;
        let active = total_clients > 0;
        vec![render_prism_tray_icon(active)]
    }

    fn tool_tip(&self) -> ToolTip {
        let total = self.snap.active_sessions.len() + self.snap.web_peers;
        let desc = if total > 0 {
            format!("{} · {} active connection(s)", self.snap.host_name, total)
        } else {
            format!("{} · Ready (Idle)", self.snap.host_name)
        };
        ToolTip {
            title: "PrismLink".to_owned(),
            description: desc,
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.open_desktop_app_or_admin(None);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let total = self.snap.active_sessions.len() + self.snap.web_peers;
        let status_label = if total > 0 {
            format!("PrismLink · {} ({total} active)", self.snap.host_name)
        } else {
            format!("PrismLink · {} (Idle)", self.snap.host_name)
        };

        let pin_label = match &self.snap.active_pin {
            Some(pin) => format!("Active PIN: {pin} — Show QR / Refresh"),
            None => "Generate 6-Digit PIN & QR Code".to_owned(),
        };

        let mut session_items: Vec<MenuItem<Self>> = self
            .snap
            .active_sessions
            .iter()
            .map(|s| {
                let sid = s.session_id.clone();
                let label = format!("Disconnect {} ({})", s.client_name, s.link_profile);
                MenuItem::Standard(StandardItem {
                    label,
                    activate: Box::new(move |tray: &mut Self| {
                        tray.admin.disconnect_session(&sid);
                    }),
                    ..Default::default()
                })
            })
            .collect();

        if session_items.is_empty() {
            session_items.push(MenuItem::Standard(StandardItem {
                label: "No active native connections".to_owned(),
                enabled: false,
                ..Default::default()
            }));
        } else {
            session_items.push(MenuItem::Separator);
            session_items.push(MenuItem::Standard(StandardItem {
                label: "Disconnect All".to_owned(),
                activate: Box::new(|tray: &mut Self| {
                    tray.admin.disconnect_all_sessions();
                }),
                ..Default::default()
            }));
        }

        let want_vd_next = !self.snap.virtual_display_active;
        let want_web_next = !self.snap.web_enabled;

        vec![
            MenuItem::Standard(StandardItem {
                label: status_label,
                enabled: false,
                ..Default::default()
            }),
            MenuItem::Standard(StandardItem {
                label: "Open PrismLink".to_owned(),
                activate: Box::new(|tray: &mut Self| {
                    tray.open_desktop_app_or_admin(None);
                }),
                ..Default::default()
            }),
            MenuItem::Separator,
            MenuItem::Standard(StandardItem {
                label: pin_label,
                activate: Box::new(|tray: &mut Self| {
                    let admin = tray.admin.clone();
                    tray.rt.spawn(async move {
                        let _ = admin.issue_pin().await;
                        let unified_exe = std::env::current_exe().ok().filter(|p| {
                            p.file_name()
                                .and_then(|n| n.to_str())
                                .is_some_and(|name| name == "prismlink")
                        });
                        if let Some(exe) = unified_exe
                            && Command::new(&exe)
                                .stdin(Stdio::null())
                                .stdout(Stdio::null())
                                .stderr(Stdio::null())
                                .spawn()
                                .is_ok()
                        {
                            return;
                        }
                        let url = admin.build_tray_admin_url(Some("pair"));
                        PrismLinkLinuxTray::open_url(&url);
                    });
                }),
                ..Default::default()
            }),
            MenuItem::SubMenu(SubMenu {
                label: format!("Active Connections ({total})"),
                submenu: session_items,
                ..Default::default()
            }),
            MenuItem::Separator,
            MenuItem::Checkmark(CheckmarkItem {
                label: "Virtual Display".to_owned(),
                checked: self.snap.virtual_display_active,
                enabled: self.snap.virtual_display_supported,
                activate: Box::new(move |tray: &mut Self| {
                    let admin = tray.admin.clone();
                    tray.rt.spawn(async move {
                        if let Err(e) = admin
                            .update_settings(AdminSettingsPatch {
                                virtual_display_active: Some(want_vd_next),
                                ..Default::default()
                            })
                            .await
                        {
                            warn!(error = %e, "Tray virtual display toggle failed");
                        }
                    });
                }),
                ..Default::default()
            }),
            MenuItem::Checkmark(CheckmarkItem {
                label: format!("Web Portal (:{})", self.snap.web_port),
                checked: self.snap.web_enabled,
                activate: Box::new(move |tray: &mut Self| {
                    let admin = tray.admin.clone();
                    tray.rt.spawn(async move {
                        if let Err(e) = admin
                            .update_settings(AdminSettingsPatch {
                                enable_webrtc_gateway: Some(want_web_next),
                                ..Default::default()
                            })
                            .await
                        {
                            warn!(error = %e, "Tray Web portal toggle failed");
                        }
                    });
                }),
                ..Default::default()
            }),
            MenuItem::Separator,
            MenuItem::Standard(StandardItem {
                label: "Open Local Admin Console (/admin)".to_owned(),
                activate: Box::new(|tray: &mut Self| {
                    let url = tray.admin.build_tray_admin_url(None);
                    Self::open_url(&url);
                }),
                ..Default::default()
            }),
            MenuItem::Standard(StandardItem {
                label: "Quit PrismLink Host".to_owned(),
                activate: Box::new(|tray: &mut Self| {
                    tray.admin.request_shutdown();
                }),
                ..Default::default()
            }),
        ]
    }
}

/// Handle keeping the Linux StatusNotifierItem tray & background status refresher alive.
pub struct LinuxTrayGuard {
    refresh_task: tokio::task::JoinHandle<()>,
}

impl LinuxTrayGuard {
    pub fn stop(self) {
        self.refresh_task.abort();
    }
}

impl Drop for LinuxTrayGuard {
    fn drop(&mut self) {
        self.refresh_task.abort();
    }
}

async fn collect_tray_snapshot(admin: &HostAdminHandle) -> TraySnapshot {
    let ov = admin.overview().await;
    let pin = admin.pin_status().await.pin;
    TraySnapshot {
        host_name: ov.host_name,
        active_sessions: ov.active_sessions,
        web_peers: ov.web_active_peers,
        web_enabled: ov.web_enabled,
        web_port: ov.web_port,
        virtual_display_supported: ov.virtual_display_supported,
        virtual_display_active: ov.active_virtual_display_id.is_some(),
        active_pin: pin,
    }
}

/// Spawn the native Linux StatusNotifierItem tray if a desktop graphical session is present.
///
/// Automatically yields to the PrismLink desktop GUI tray while the GUI holds
/// `$XDG_RUNTIME_DIR/prismlink-gui-tray.lock`, and seamlessly re-registers the lightweight
/// pure-D-Bus `ksni` tray as soon as the GUI exits (or when `prismlink.service` runs standalone).
pub async fn spawn_linux_tray_if_graphical(admin: HostAdminHandle) -> Option<LinuxTrayGuard> {
    let has_gui =
        std::env::var_os("WAYLAND_DISPLAY").is_some() || std::env::var_os("DISPLAY").is_some();
    if !has_gui {
        debug!("Headless session detected (no WAYLAND_DISPLAY/DISPLAY); skipping system tray");
        return None;
    }

    let rt = TokioHandle::current();
    let initial_handle = if is_gui_tray_active() {
        debug!("PrismLink desktop GUI tray already active; deferring host ksni tray");
        None
    } else {
        let snap = collect_tray_snapshot(&admin).await;
        let tray = PrismLinkLinuxTray {
            admin: admin.clone(),
            rt: rt.clone(),
            snap,
        };
        match tray.assume_sni_available(true).spawn().await {
            Ok(handle) => {
                info!("Linux StatusNotifierItem system tray registered (KDE/GNOME)");
                Some(handle)
            }
            Err(e) => {
                warn!(error = %e, "Could not register Linux system tray immediately; will retry");
                None
            }
        }
    };

    let refresh_task = tokio::spawn(async move {
        let mut handle = initial_handle;
        let mut last_spawn_error: Option<Instant> = if handle.is_none() && !is_gui_tray_active() {
            Some(Instant::now())
        } else {
            None
        };
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Consume the immediate first tick since we already handled initial registration above.
        interval.tick().await;

        loop {
            interval.tick().await;
            if is_gui_tray_active() {
                if let Some(h) = handle.take() {
                    h.shutdown().await;
                    info!("Yielded Linux host tray to active PrismLink desktop GUI tray");
                }
                last_spawn_error = None;
                continue;
            }

            if handle.is_none() {
                if last_spawn_error.is_some_and(|t| t.elapsed() < Duration::from_secs(10)) {
                    continue;
                }
                let snap = collect_tray_snapshot(&admin).await;
                let tray = PrismLinkLinuxTray {
                    admin: admin.clone(),
                    rt: rt.clone(),
                    snap,
                };
                match tray.assume_sni_available(true).spawn().await {
                    Ok(h) => {
                        info!("Linux StatusNotifierItem system tray registered (KDE/GNOME)");
                        handle = Some(h);
                        last_spawn_error = None;
                    }
                    Err(e) => {
                        last_spawn_error = Some(Instant::now());
                        debug!(error = %e, "Linux system tray retry deferred");
                    }
                }
                continue;
            }

            if let Some(h) = &handle {
                let new_snap = collect_tray_snapshot(&admin).await;
                let _ = h
                    .update(move |t| {
                        t.snap = new_snap;
                    })
                    .await;
            }
        }
    });

    Some(LinuxTrayGuard { refresh_task })
}

/// Procedural 32×32 ARGB32 geometric Prism diamond icon (big-endian ARGB per SNI spec).
fn render_prism_tray_icon(active: bool) -> Icon {
    const SIZE: i32 = 32;
    let mut data = vec![0u8; (SIZE * SIZE * 4) as usize];
    let (accent_r, accent_g, accent_b) = if active {
        (0x10u8, 0xB9u8, 0x81u8) // Emerald active
    } else {
        (0x38u8, 0xBDu8, 0xF8u8) // Prism Cyan idle
    };

    for y in 0..SIZE {
        for x in 0..SIZE {
            let cx = x as f32 - 15.5;
            let cy = y as f32 - 15.5;
            let dist = cx.abs() + cy.abs();
            let idx = ((y * SIZE + x) * 4) as usize;
            if dist <= 13.5 {
                let is_border = dist >= 10.5;
                let is_core = dist <= 5.5;
                let (a, r, g, b) = if is_core || is_border {
                    (0xFF, accent_r, accent_g, accent_b)
                } else {
                    (0xF0, 0x12, 0x14, 0x1A)
                };
                data[idx] = a;
                data[idx + 1] = r;
                data[idx + 2] = g;
                data[idx + 3] = b;
            }
        }
    }

    Icon {
        width: SIZE,
        height: SIZE,
        data,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gui_tray_lock_coordinates_single_tray_ownership() {
        let path = std::env::temp_dir().join(format!(
            "prismlink-gui-tray-test-{}.lock",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);

        assert!(!is_gui_tray_active_at(&path));

        let holder = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .unwrap();
        // SAFETY: `holder` owns a valid open fd for the lifetime of this test scope.
        assert_eq!(
            unsafe { libc::flock(holder.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
            0
        );
        assert!(
            is_gui_tray_active_at(&path),
            "host tray must yield while GUI holds exclusive flock"
        );

        drop(holder);
        assert!(
            !is_gui_tray_active_at(&path),
            "host tray must reclaim ownership once GUI releases flock"
        );

        let _ = std::fs::remove_file(&path);
    }
}
