use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use prismlink_host_core::{CursorCaptureSnapshot, HostError, InputInjector};
use prismlink_media_common::MouseButton;
use windows::Win32::Foundation::RECT;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
    SendInput,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CURSOR_SHOWING, CURSORINFO, GetClipCursor, GetCursorInfo, GetSystemMetrics, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use crate::capture_dxgi::enumerate_all_dxgi_displays;
use crate::keymap::{WinRect, hid_usage_to_win_scancode, map_monitor_norm_to_virtual_desktop};

#[derive(Debug)]
struct CachedTopology {
    refreshed_at: Instant,
    vdesk: WinRect,
    monitors: Vec<(u32, WinRect)>,
}

/// Win32 raw relative mouse, multi-monitor `MOUSEEVENTF_VIRTUALDESK` absolute pointer,
/// and full PS/2 Set-1 scancode injector (`SendInput`).
#[derive(Debug, Default)]
pub struct WindowsInputInjector {
    topology_cache: Mutex<Option<CachedTopology>>,
    scroll_v120_acc: Mutex<(f32, f32)>,
    pressed_keys: Mutex<HashSet<(u16, bool)>>,
    pressed_buttons_mask: AtomicU8,
}

impl WindowsInputInjector {
    fn lookup_display_geometry(&self, display_id: u32) -> (WinRect, Option<WinRect>) {
        if let Ok(mut guard) = self.topology_cache.lock() {
            let needs_refresh = guard
                .as_ref()
                .is_none_or(|c| c.refreshed_at.elapsed() >= Duration::from_secs(10));
            if needs_refresh {
                let vdesk = Self::virtual_desktop_rect();
                let monitors = enumerate_all_dxgi_displays()
                    .map(|ds| {
                        ds.into_iter()
                            .map(|d| (d.info.display_id, d.rect))
                            .collect()
                    })
                    .unwrap_or_default();
                *guard = Some(CachedTopology {
                    refreshed_at: Instant::now(),
                    vdesk,
                    monitors,
                });
            }
            if let Some(cache) = guard.as_ref() {
                let mon = cache
                    .monitors
                    .iter()
                    .find(|(id, _)| *id == display_id)
                    .map(|(_, rect)| *rect);
                return (cache.vdesk, mon);
            }
        }
        (Self::virtual_desktop_rect(), None)
    }

    fn send_single(input: INPUT) -> Result<(), HostError> {
        let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
        if sent == 0 {
            // Re-attach to active input desktop (e.g. UAC / Winlogon) and retry once.
            if crate::service_scm::ensure_active_input_desktop() {
                let retry = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
                if retry > 0 {
                    return Ok(());
                }
            }
            return Err(HostError::Input("Win32 SendInput failed".into()));
        }
        Ok(())
    }

    fn virtual_desktop_rect() -> WinRect {
        unsafe {
            let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
            let h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
            WinRect {
                left,
                top,
                right: left + w,
                bottom: top + h,
            }
        }
    }
}

impl InputInjector for WindowsInputInjector {
    fn move_mouse_relative(&self, dx: f32, dy: f32) -> Result<(), HostError> {
        if !dx.is_finite() || !dy.is_finite() {
            return Ok(());
        }
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: dx.round() as i32,
                    dy: dy.round() as i32,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        Self::send_single(input)
    }

    fn move_mouse_absolute(
        &self,
        norm_x: f32,
        norm_y: f32,
        display_id: u32,
    ) -> Result<(), HostError> {
        if !norm_x.is_finite() || !norm_y.is_finite() {
            return Ok(());
        }
        let (vdesk, mon_opt) = self.lookup_display_geometry(display_id);
        let (dx, dy) = if let Some(mon_rect) = mon_opt {
            map_monitor_norm_to_virtual_desktop(norm_x, norm_y, mon_rect, vdesk)
        } else {
            (
                (norm_x.clamp(0.0, 1.0) * 65535.0).round() as i32,
                (norm_y.clamp(0.0, 1.0) * 65535.0).round() as i32,
            )
        };
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        Self::send_single(input)
    }

    fn mouse_button(&self, button: MouseButton, pressed: bool) -> Result<(), HostError> {
        let bit: u8 = match button {
            MouseButton::Left => 1 << 0,
            MouseButton::Right => 1 << 1,
            MouseButton::Middle => 1 << 2,
            MouseButton::SideBack => 1 << 3,
            MouseButton::SideForward => 1 << 4,
        };
        if pressed {
            self.pressed_buttons_mask.fetch_or(bit, Ordering::AcqRel);
        } else {
            self.pressed_buttons_mask.fetch_and(!bit, Ordering::AcqRel);
        }
        let (flags, data) = match (button, pressed) {
            (MouseButton::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
            (MouseButton::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
            (MouseButton::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
            (MouseButton::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
            (MouseButton::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
            (MouseButton::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
            (MouseButton::SideBack, true) => (MOUSEEVENTF_XDOWN, 1),
            (MouseButton::SideBack, false) => (MOUSEEVENTF_XUP, 1),
            (MouseButton::SideForward, true) => (MOUSEEVENTF_XDOWN, 2),
            (MouseButton::SideForward, false) => (MOUSEEVENTF_XUP, 2),
        };
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: data,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        Self::send_single(input)
    }

    fn mouse_scroll(&self, delta_x: f32, delta_y: f32) -> Result<(), HostError> {
        if !delta_x.is_finite() || !delta_y.is_finite() {
            return Ok(());
        }
        let (step_x, step_y) = {
            let mut acc = self.scroll_v120_acc.lock().unwrap();
            if (delta_x > 0.0 && acc.0 < 0.0) || (delta_x < 0.0 && acc.0 > 0.0) {
                acc.0 = 0.0;
            }
            if (delta_y > 0.0 && acc.1 < 0.0) || (delta_y < 0.0 && acc.1 > 0.0) {
                acc.1 = 0.0;
            }
            acc.0 += delta_x * 120.0;
            acc.1 += delta_y * 120.0;
            let sx = (acc.0.trunc() as i32).clamp(-12_000, 12_000);
            let sy = (acc.1.trunc() as i32).clamp(-12_000, 12_000);
            acc.0 -= sx as f32;
            acc.1 -= sy as f32;
            (sx, sy)
        };
        if step_y != 0 {
            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: step_y as u32,
                        dwFlags: MOUSEEVENTF_WHEEL,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            Self::send_single(input)?;
        }
        if step_x != 0 {
            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: step_x as u32,
                        dwFlags: MOUSEEVENTF_HWHEEL,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            Self::send_single(input)?;
        }
        Ok(())
    }

    fn key_event(&self, hid_usage: u16, pressed: bool) -> Result<(), HostError> {
        let Some((scancode, extended)) = hid_usage_to_win_scancode(hid_usage) else {
            return Ok(());
        };
        if let Ok(mut held) = self.pressed_keys.lock() {
            if pressed {
                held.insert((scancode, extended));
            } else {
                held.remove(&(scancode, extended));
            }
        }
        let mut flags = KEYEVENTF_SCANCODE;
        if extended {
            flags |= KEYEVENTF_EXTENDEDKEY;
        }
        if !pressed {
            flags |= KEYEVENTF_KEYUP;
        }
        let input = INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: Default::default(),
                    wScan: scancode,
                    dwFlags: flags,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        Self::send_single(input)
    }

    fn release_all_keys(&self) -> Result<(), HostError> {
        let held: Vec<(u16, bool)> = self
            .pressed_keys
            .lock()
            .map(|mut g| g.drain().collect())
            .unwrap_or_default();
        for (scancode, extended) in held {
            let mut flags = KEYEVENTF_SCANCODE | KEYEVENTF_KEYUP;
            if extended {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            let input = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: Default::default(),
                        wScan: scancode,
                        dwFlags: flags,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            let _ = Self::send_single(input);
        }
        Ok(())
    }

    fn release_all_mouse_buttons(&self) -> Result<(), HostError> {
        let mask = self.pressed_buttons_mask.swap(0, Ordering::AcqRel);
        for (bit, btn) in [
            (1u8 << 0, MouseButton::Left),
            (1u8 << 1, MouseButton::Right),
            (1u8 << 2, MouseButton::Middle),
            (1u8 << 3, MouseButton::SideBack),
            (1u8 << 4, MouseButton::SideForward),
        ] {
            if (mask & bit) != 0 {
                let _ = self.mouse_button(btn, false);
            }
        }
        Ok(())
    }

    fn query_cursor_capture_state(&self) -> Option<CursorCaptureSnapshot> {
        unsafe {
            let mut ci = CURSORINFO {
                cbSize: std::mem::size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            let got_ci = GetCursorInfo(&mut ci).is_ok();
            let cursor_visible = if got_ci {
                (ci.flags.0 & CURSOR_SHOWING.0) != 0
            } else {
                true
            };
            let mut clip = RECT::default();
            let mut tiny_center_clip = false;
            let mut cursor_confined = false;
            if GetClipCursor(&mut clip).is_ok() {
                let clip_w = (clip.right - clip.left).max(0) as i64;
                let clip_h = (clip.bottom - clip.top).max(0) as i64;
                let vdesk_w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1) as i64;
                let vdesk_h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1) as i64;
                if clip_w > 0 && clip_h > 0 {
                    // Only a tiny pin-box clip (<=64x64) indicates FPS camera lock when cursor is
                    // visible; normal window/monitor clips with a visible cursor (MOBA/RTS/multi-
                    // monitor/window drag) MUST remain in absolute Office mode!
                    tiny_center_clip = clip_w <= 64 && clip_h <= 64;
                    let sub_vdesk_clip = clip_w < vdesk_w || clip_h < vdesk_h;
                    cursor_confined = tiny_center_clip || (!cursor_visible && sub_vdesk_clip);
                }
            }
            if !got_ci && !cursor_confined {
                return None;
            }
            Some(CursorCaptureSnapshot {
                pointer_locked_or_hidden: !cursor_visible || tiny_center_clip,
                cursor_visible,
                cursor_confined,
            })
        }
    }

    fn inject_utf8_text(&self, text: &str) -> Result<(), HostError> {
        for unit in text.encode_utf16() {
            let down = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: Default::default(),
                        wScan: unit,
                        dwFlags: KEYEVENTF_UNICODE,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            let up = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: Default::default(),
                        wScan: unit,
                        dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            Self::send_single(down)?;
            Self::send_single(up)?;
        }
        Ok(())
    }
}
