use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use prismlink_host_core::{AdminSettingsPatch, HostAdminHandle, HostShutdownKind};
use tokio::runtime::Handle as TokioHandle;
use tracing::warn;
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, MSG, PM_REMOVE, PeekMessageW,
    RegisterClassW, TranslateMessage, WM_ENDSESSION, WM_QUERYENDSESSION, WNDCLASSW,
};
use windows::core::PCWSTR;

static OS_ENDSESSION_REQUESTED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn endsession_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_QUERYENDSESSION {
        OS_ENDSESSION_REQUESTED.store(true, Ordering::Release);
        return LRESULT(1);
    }
    if msg == WM_ENDSESSION {
        if wparam.0 != 0 {
            OS_ENDSESSION_REQUESTED.store(true, Ordering::Release);
        }
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Builds a native Win32 `tray-icon` on the Windows main thread and returns it along with menu IDs.
pub struct WindowsTray {
    _tray: TrayIcon,
    endsession_hwnd: Option<isize>,
    id_pin: tray_icon::menu::MenuId,
    id_open_admin: tray_icon::menu::MenuId,
    id_disconnect: tray_icon::menu::MenuId,
    id_toggle_web: tray_icon::menu::MenuId,
    id_toggle_vd: tray_icon::menu::MenuId,
    id_quit: tray_icon::menu::MenuId,
    web_enabled: bool,
    vd_active: bool,
}

impl Drop for WindowsTray {
    fn drop(&mut self) {
        if let Some(raw) = self.endsession_hwnd.take() {
            let _ = unsafe { DestroyWindow(HWND(raw as *mut std::ffi::c_void)) };
        }
    }
}

impl WindowsTray {
    pub fn create(host_name: &str, web_enabled: bool) -> Result<Self, String> {
        OS_ENDSESSION_REQUESTED.store(false, Ordering::Release);
        let endsession_hwnd = unsafe {
            let cls_name: Vec<u16> = "PrismLinkEndSessionWnd\0".encode_utf16().collect();
            let wc = WNDCLASSW {
                lpfnWndProc: Some(endsession_wnd_proc),
                lpszClassName: PCWSTR(cls_name.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);
            CreateWindowExW(
                Default::default(),
                PCWSTR(cls_name.as_ptr()),
                PCWSTR::null(),
                Default::default(),
                0,
                0,
                0,
                0,
                None,
                None,
                None,
                None,
            )
            .ok()
            .map(|h| h.0 as isize)
        };
        let menu = Menu::new();
        let header = MenuItem::new(format!("PrismLink Host · {host_name}"), false, None);
        let item_pin = MenuItem::new("Generate 6-Digit PIN & QR Code", true, None);
        let item_disconnect = MenuItem::new("Disconnect Active Sessions", true, None);
        let item_toggle_vd = MenuItem::new("Toggle Virtual Display", true, None);
        let item_toggle_web = MenuItem::new("Toggle Web Portal", true, None);
        let item_open_admin = MenuItem::new("Open Local Admin Console (/admin)", true, None);
        let item_quit = MenuItem::new("Quit PrismLink Host", true, None);

        let _ = menu.append(&header);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_pin);
        let _ = menu.append(&item_disconnect);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_toggle_vd);
        let _ = menu.append(&item_toggle_web);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_open_admin);
        let _ = menu.append(&item_quit);

        let icon = build_rgba_prism_icon()?;
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip(format!("PrismLink Host · {host_name}"))
            .with_icon(icon)
            .build()
            .map_err(|e| e.to_string())?;

        Ok(Self {
            _tray: tray,
            endsession_hwnd,
            id_pin: item_pin.id().clone(),
            id_open_admin: item_open_admin.id().clone(),
            id_disconnect: item_disconnect.id().clone(),
            id_toggle_web: item_toggle_web.id().clone(),
            id_toggle_vd: item_toggle_vd.id().clone(),
            id_quit: item_quit.id().clone(),
            web_enabled,
            vd_active: false,
        })
    }

    /// Pump native Win32 messages and poll menu events from the OS main thread loop until shutdown.
    pub fn poll_events(&mut self, admin: &HostAdminHandle, rt: &TokioHandle) {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if OS_ENDSESSION_REQUESTED.swap(false, Ordering::AcqRel) {
            admin.request_shutdown_with_kind(HostShutdownKind::OsPowerOff);
            return;
        }
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == self.id_pin {
                let admin_c = admin.clone();
                rt.spawn(async move {
                    let _ = admin_c.issue_pin().await;
                    let url = admin_c.build_tray_admin_url(Some("pair"));
                    open_browser_windows(&url);
                });
            } else if ev.id == self.id_open_admin {
                let url = admin.build_tray_admin_url(None);
                open_browser_windows(&url);
            } else if ev.id == self.id_disconnect {
                admin.disconnect_all_sessions();
            } else if ev.id == self.id_toggle_web {
                self.web_enabled = !self.web_enabled;
                let want = self.web_enabled;
                let admin_c = admin.clone();
                rt.spawn(async move {
                    if let Err(e) = admin_c
                        .update_settings(AdminSettingsPatch {
                            enable_webrtc_gateway: Some(want),
                            ..Default::default()
                        })
                        .await
                    {
                        warn!(error = %e, "Windows tray web toggle failed");
                    }
                });
            } else if ev.id == self.id_toggle_vd {
                self.vd_active = !self.vd_active;
                let want = self.vd_active;
                let admin_c = admin.clone();
                rt.spawn(async move {
                    if let Err(e) = admin_c
                        .update_settings(AdminSettingsPatch {
                            virtual_display_active: Some(want),
                            ..Default::default()
                        })
                        .await
                    {
                        warn!(error = %e, "Windows tray virtual display toggle failed");
                    }
                });
            } else if ev.id == self.id_quit {
                admin.request_shutdown();
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn open_browser_windows(url: &str) {
    // Only allow local loopback admin URLs; invoke url.dll directly without `cmd.exe`
    // so `&next=pair` query parameters are never interpreted as command separators (L-1).
    if !url.starts_with("http://127.0.0.1:") && !url.starts_with("http://localhost:") {
        warn!(url = %url, "Refusing to launch non-loopback tray URL");
        return;
    }
    let _ = Command::new("rundll32.exe")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn();
}

fn build_rgba_prism_icon() -> Result<Icon, String> {
    const SIZE: u32 = 32;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let cx = x as f32 - 15.5;
            let cy = y as f32 - 15.5;
            let dist = cx.abs() + cy.abs();
            let idx = ((y * SIZE + x) * 4) as usize;
            if dist <= 13.5 {
                let accent = dist >= 10.5 || dist <= 5.5;
                let (r, g, b, a) = if accent {
                    (0x38, 0xBD, 0xF8, 0xFF)
                } else {
                    (0x12, 0x14, 0x1A, 0xF0)
                };
                rgba[idx] = r;
                rgba[idx + 1] = g;
                rgba[idx + 2] = b;
                rgba[idx + 3] = a;
            }
        }
    }
    Icon::from_rgba(rgba, SIZE, SIZE).map_err(|e| e.to_string())
}
