use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use prismlink_host_core::tray::native::{NativeTray, TrayAction};
use prismlink_host_core::{AdminSettingsPatch, HostAdminHandle, HostShutdownKind};
use tokio::runtime::Handle as TokioHandle;
use tracing::warn;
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

/// Builds a native Win32 `tray-icon` on the Windows main thread and returns it.
pub struct WindowsTray {
    tray: NativeTray,
    endsession_hwnd: Option<isize>,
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
    pub fn create(
        host_name: &str,
        web_enabled: bool,
        admin: &HostAdminHandle,
    ) -> Result<Self, String> {
        let tray = NativeTray::create(host_name, admin)?;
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
        Ok(Self {
            tray,
            endsession_hwnd,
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
        self.tray.refresh_language(admin);
        while let Some(action) = self.tray.next_action() {
            match action {
                TrayAction::Pin => {
                    let admin_c = admin.clone();
                    rt.spawn(async move {
                        let _ = admin_c.issue_pin().await;
                        let url = admin_c.build_tray_admin_url(Some("pair"));
                        open_browser_windows(&url);
                    });
                }
                TrayAction::Admin => {
                    let url = admin.build_tray_admin_url(None);
                    open_browser_windows(&url);
                }
                TrayAction::Disconnect => {
                    admin.disconnect_all_sessions();
                }
                TrayAction::ToggleWeb => {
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
                }
                TrayAction::ToggleDisplay => {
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
                }
                TrayAction::Quit => {
                    admin.request_shutdown();
                }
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
