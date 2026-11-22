use prismlink_host_core::{HostError, InputInjector};
use prismlink_media_common::MouseButton;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
    KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT, SendInput,
};

/// Win32 raw relative mouse & PS/2 Set-1 scancode injector (`SendInput`).
#[derive(Debug, Default)]
pub struct WindowsInputInjector;

impl WindowsInputInjector {
    fn send_single(input: INPUT) -> Result<(), HostError> {
        let sent = unsafe { SendInput(&[input], std::mem::size_of::<INPUT>() as i32) };
        if sent == 0 {
            return Err(HostError::Input("Win32 SendInput failed".into()));
        }
        Ok(())
    }
}

impl InputInjector for WindowsInputInjector {
    fn move_mouse_relative(&self, dx: f32, dy: f32) -> Result<(), HostError> {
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
        _display_id: u32,
    ) -> Result<(), HostError> {
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: (norm_x.clamp(0.0, 1.0) * 65535.0) as i32,
                    dy: (norm_y.clamp(0.0, 1.0) * 65535.0) as i32,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        Self::send_single(input)
    }

    fn mouse_button(&self, button: MouseButton, pressed: bool) -> Result<(), HostError> {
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
        if delta_y.abs() > f32::EPSILON {
            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: (delta_y * 120.0) as i32 as u32,
                        dwFlags: MOUSEEVENTF_WHEEL,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            };
            Self::send_single(input)?;
        }
        if delta_x.abs() > f32::EPSILON {
            let input = INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: (delta_x * 120.0) as i32 as u32,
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

/// USB HID Usage Page 0x07 -> Windows PS/2 Set-1 scancode (+ extended flag).
fn hid_usage_to_win_scancode(hid: u16) -> Option<(u16, bool)> {
    match hid {
        0x04 => Some((0x1E, false)),                              // A
        0x05 => Some((0x30, false)),                              // B
        0x06 => Some((0x2E, false)),                              // C
        0x07 => Some((0x20, false)),                              // D
        0x08 => Some((0x12, false)),                              // E
        0x09 => Some((0x21, false)),                              // F
        0x0A => Some((0x22, false)),                              // G
        0x0B => Some((0x23, false)),                              // H
        0x0C => Some((0x17, false)),                              // I
        0x0D => Some((0x24, false)),                              // J
        0x0E => Some((0x25, false)),                              // K
        0x0F => Some((0x26, false)),                              // L
        0x10 => Some((0x32, false)),                              // M
        0x11 => Some((0x31, false)),                              // N
        0x12 => Some((0x18, false)),                              // O
        0x13 => Some((0x19, false)),                              // P
        0x14 => Some((0x10, false)),                              // Q
        0x15 => Some((0x13, false)),                              // R
        0x16 => Some((0x1F, false)),                              // S
        0x17 => Some((0x14, false)),                              // T
        0x18 => Some((0x16, false)),                              // U
        0x19 => Some((0x2F, false)),                              // V
        0x1A => Some((0x11, false)),                              // W
        0x1B => Some((0x2D, false)),                              // X
        0x1C => Some((0x15, false)),                              // Y
        0x1D => Some((0x2C, false)),                              // Z
        0x1E..=0x27 => Some(((hid - 0x1E + 0x02) as u16, false)), // 1..0
        0x28 => Some((0x1C, false)),                              // Enter
        0x29 => Some((0x01, false)),                              // Esc
        0x2A => Some((0x0E, false)),                              // Backspace
        0x2B => Some((0x0F, false)),                              // Tab
        0x2C => Some((0x39, false)),                              // Space
        0x4F => Some((0x4D, true)),                               // Right
        0x50 => Some((0x4B, true)),                               // Left
        0x51 => Some((0x50, true)),                               // Down
        0x52 => Some((0x48, true)),                               // Up
        0xE0 => Some((0x1D, false)),                              // LCtrl
        0xE1 => Some((0x2A, false)),                              // LShift
        0xE2 => Some((0x38, false)),                              // LAlt
        0xE3 => Some((0x5B, true)),                               // LWin
        0xE4 => Some((0x1D, true)),                               // RCtrl
        0xE5 => Some((0x36, false)),                              // RShift
        0xE6 => Some((0x38, true)),                               // RAlt
        0xE7 => Some((0x5C, true)),                               // RWin
        _ => None,
    }
}
