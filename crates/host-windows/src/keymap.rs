//! Pure-logic Windows keymap, multi-monitor virtual desktop math, and ViGEm X360 report mapping.
//! Compiled on ALL operating systems so cross-platform unit tests run natively on Linux/macOS/Windows CI.

/// Monitor or virtual desktop rectangle in Windows screen coordinates (supports negative origins).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WinRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl WinRect {
    pub const fn width(&self) -> i32 {
        self.right - self.left
    }

    pub const fn height(&self) -> i32 {
        self.bottom - self.top
    }
}

/// Map normalized `[0.0, 1.0]` pointer coordinates within `monitor` into Win32 `MOUSEEVENTF_ABSOLUTE |
/// MOUSEEVENTF_VIRTUALDESK` `[0, 65535]` coordinates across the entire virtual desktop (including
/// monitors placed at negative X/Y coordinates to the left/above the primary display).
pub fn map_monitor_norm_to_virtual_desktop(
    norm_x: f32,
    norm_y: f32,
    monitor: WinRect,
    virtual_desktop: WinRect,
) -> (i32, i32) {
    let vw = virtual_desktop.width().max(1) as f64;
    let vh = virtual_desktop.height().max(1) as f64;
    let mon_x = f64::from(monitor.left)
        + f64::from(monitor.width().max(1)) * f64::from(norm_x.clamp(0.0, 1.0));
    let mon_y = f64::from(monitor.top)
        + f64::from(monitor.height().max(1)) * f64::from(norm_y.clamp(0.0, 1.0));
    let abs_x = (((mon_x - f64::from(virtual_desktop.left)) / vw) * 65535.0)
        .round()
        .clamp(0.0, 65535.0) as i32;
    let abs_y = (((mon_y - f64::from(virtual_desktop.top)) / vh) * 65535.0)
        .round()
        .clamp(0.0, 65535.0) as i32;
    (abs_x, abs_y)
}

/// Complete USB HID Usage Page `0x07` -> Windows PS/2 Set-1 scancode (`(scancode, extended_key)`).
/// Covers A–Z, 0–9, all punctuation, F1–F24, navigation cluster, PrintScreen/Pause/ScrollLock,
/// complete numpad, and all 8 modifiers.
pub fn hid_usage_to_win_scancode(hid: u16) -> Option<(u16, bool)> {
    match hid {
        // Letters A..Z
        0x04 => Some((0x1E, false)), // A
        0x05 => Some((0x30, false)), // B
        0x06 => Some((0x2E, false)), // C
        0x07 => Some((0x20, false)), // D
        0x08 => Some((0x12, false)), // E
        0x09 => Some((0x21, false)), // F
        0x0A => Some((0x22, false)), // G
        0x0B => Some((0x23, false)), // H
        0x0C => Some((0x17, false)), // I
        0x0D => Some((0x24, false)), // J
        0x0E => Some((0x25, false)), // K
        0x0F => Some((0x26, false)), // L
        0x10 => Some((0x32, false)), // M
        0x11 => Some((0x31, false)), // N
        0x12 => Some((0x18, false)), // O
        0x13 => Some((0x19, false)), // P
        0x14 => Some((0x10, false)), // Q
        0x15 => Some((0x13, false)), // R
        0x16 => Some((0x1F, false)), // S
        0x17 => Some((0x14, false)), // T
        0x18 => Some((0x16, false)), // U
        0x19 => Some((0x2F, false)), // V
        0x1A => Some((0x11, false)), // W
        0x1B => Some((0x2D, false)), // X
        0x1C => Some((0x15, false)), // Y
        0x1D => Some((0x2C, false)), // Z
        // Top-row digits 1..9, 0
        0x1E..=0x27 => Some(((hid - 0x1E + 0x02), false)),
        // Control & punctuation
        0x28 => Some((0x1C, false)), // Enter
        0x29 => Some((0x01, false)), // Escape
        0x2A => Some((0x0E, false)), // Backspace
        0x2B => Some((0x0F, false)), // Tab
        0x2C => Some((0x39, false)), // Space
        0x2D => Some((0x0C, false)), // Minus -
        0x2E => Some((0x0D, false)), // Equal =
        0x2F => Some((0x1A, false)), // Left Bracket [
        0x30 => Some((0x1B, false)), // Right Bracket ]
        0x31 => Some((0x2B, false)), // Backslash \
        0x32 => Some((0x2B, false)), // Non-US # / ~
        0x33 => Some((0x27, false)), // Semicolon ;
        0x34 => Some((0x28, false)), // Apostrophe '
        0x35 => Some((0x29, false)), // Grave `
        0x36 => Some((0x33, false)), // Comma ,
        0x37 => Some((0x34, false)), // Period .
        0x38 => Some((0x35, false)), // Slash /
        0x39 => Some((0x3A, false)), // CapsLock
        // Function keys F1..F10, F11, F12
        0x3A..=0x43 => Some(((hid - 0x3A + 0x3B), false)),
        0x44 => Some((0x57, false)), // F11
        0x45 => Some((0x58, false)), // F12
        // System & navigation cluster
        0x46 => Some((0x37, true)),  // PrintScreen
        0x47 => Some((0x46, false)), // ScrollLock
        0x48 => Some((0x45, false)), // Pause
        0x49 => Some((0x52, true)),  // Insert
        0x4A => Some((0x47, true)),  // Home
        0x4B => Some((0x49, true)),  // PageUp
        0x4C => Some((0x53, true)),  // Delete
        0x4D => Some((0x4F, true)),  // End
        0x4E => Some((0x51, true)),  // PageDown
        0x4F => Some((0x4D, true)),  // RightArrow
        0x50 => Some((0x4B, true)),  // LeftArrow
        0x51 => Some((0x50, true)),  // DownArrow
        0x52 => Some((0x48, true)),  // UpArrow
        // Numpad
        0x53 => Some((0x45, true)),  // NumLock
        0x54 => Some((0x35, true)),  // KP /
        0x55 => Some((0x37, false)), // KP *
        0x56 => Some((0x4A, false)), // KP -
        0x57 => Some((0x4E, false)), // KP +
        0x58 => Some((0x1C, true)),  // KP Enter
        0x59 => Some((0x4F, false)), // KP 1
        0x5A => Some((0x50, false)), // KP 2
        0x5B => Some((0x51, false)), // KP 3
        0x5C => Some((0x4B, false)), // KP 4
        0x5D => Some((0x4C, false)), // KP 5
        0x5E => Some((0x4D, false)), // KP 6
        0x5F => Some((0x47, false)), // KP 7
        0x60 => Some((0x48, false)), // KP 8
        0x61 => Some((0x49, false)), // KP 9
        0x62 => Some((0x52, false)), // KP 0
        0x63 => Some((0x53, false)), // KP .
        0x64 => Some((0x56, false)), // Non-US Backslash
        0x65 => Some((0x5D, true)),  // Application / Context Menu
        // F13..F24
        0x68..=0x73 => Some(((hid - 0x68 + 0x64), false)),
        // Modifiers
        0xE0 => Some((0x1D, false)), // LCtrl
        0xE1 => Some((0x2A, false)), // LShift
        0xE2 => Some((0x38, false)), // LAlt
        0xE3 => Some((0x5B, true)),  // LWin
        0xE4 => Some((0x1D, true)),  // RCtrl
        0xE5 => Some((0x36, false)), // RShift
        0xE6 => Some((0x38, true)),  // RAlt
        0xE7 => Some((0x5C, true)),  // RWin
        _ => None,
    }
}

/// Convert PrismLink `GamepadState.buttons` bitmask into ViGEmBus `XUSB_REPORT.wButtons` flags.
pub fn gamepad_buttons_to_xusb(mask: u32) -> u16 {
    let mut out: u16 = 0;
    // PrismLink button bit convention (matching client-desktop, Android & host-linux):
    // 0:A, 1:B, 2:X, 3:Y, 4:Back, 5:Guide, 6:Start, 7:LS, 8:RS, 9:LB, 10:RB,
    // 11:DUp, 12:DDown, 13:DLeft, 14:DRight
    if mask & (1 << 0) != 0 {
        out |= 0x1000; // XUSB_GAMEPAD_A
    }
    if mask & (1 << 1) != 0 {
        out |= 0x2000; // XUSB_GAMEPAD_B
    }
    if mask & (1 << 2) != 0 {
        out |= 0x4000; // XUSB_GAMEPAD_X
    }
    if mask & (1 << 3) != 0 {
        out |= 0x8000; // XUSB_GAMEPAD_Y
    }
    if mask & (1 << 4) != 0 {
        out |= 0x0020; // XUSB_GAMEPAD_BACK
    }
    if mask & (1 << 5) != 0 {
        out |= 0x0400; // XUSB_GAMEPAD_GUIDE
    }
    if mask & (1 << 6) != 0 {
        out |= 0x0010; // XUSB_GAMEPAD_START
    }
    if mask & (1 << 7) != 0 {
        out |= 0x0040; // XUSB_GAMEPAD_LEFT_THUMB
    }
    if mask & (1 << 8) != 0 {
        out |= 0x0080; // XUSB_GAMEPAD_RIGHT_THUMB
    }
    if mask & (1 << 9) != 0 {
        out |= 0x0100; // XUSB_GAMEPAD_LEFT_SHOULDER
    }
    if mask & (1 << 10) != 0 {
        out |= 0x0200; // XUSB_GAMEPAD_RIGHT_SHOULDER
    }
    if mask & (1 << 11) != 0 {
        out |= 0x0001; // XUSB_GAMEPAD_DPAD_UP
    }
    if mask & (1 << 12) != 0 {
        out |= 0x0002; // XUSB_GAMEPAD_DPAD_DOWN
    }
    if mask & (1 << 13) != 0 {
        out |= 0x0004; // XUSB_GAMEPAD_DPAD_LEFT
    }
    if mask & (1 << 14) != 0 {
        out |= 0x0008; // XUSB_GAMEPAD_DPAD_RIGHT
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_hid_scancode_table_covers_full_keyboard_f1_to_f24_and_numpad() {
        // Letters, digits, punctuation, F1-F24, navigation, numpad, modifiers
        assert_eq!(hid_usage_to_win_scancode(0x04), Some((0x1E, false))); // A
        assert_eq!(hid_usage_to_win_scancode(0x3A), Some((0x3B, false))); // F1
        assert_eq!(hid_usage_to_win_scancode(0x45), Some((0x58, false))); // F12
        assert_eq!(hid_usage_to_win_scancode(0x68), Some((0x64, false))); // F13
        assert_eq!(hid_usage_to_win_scancode(0x73), Some((0x6F, false))); // F24
        assert_eq!(hid_usage_to_win_scancode(0x4C), Some((0x53, true))); // Delete (extended)
        assert_eq!(hid_usage_to_win_scancode(0x58), Some((0x1C, true))); // KP Enter (extended)
        assert_eq!(hid_usage_to_win_scancode(0x36), Some((0x33, false))); // Comma
        assert_eq!(hid_usage_to_win_scancode(0xE3), Some((0x5B, true))); // LWin
    }

    #[test]
    fn virtual_desktop_mouse_mapping_handles_negative_left_monitor() {
        // Secondary monitor 1920x1080 placed to the LEFT of primary 1920x1080 => [-1920..1920]
        let left_mon = WinRect {
            left: -1920,
            top: 0,
            right: 0,
            bottom: 1080,
        };
        let vdesk = WinRect {
            left: -1920,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let (x0, y0) = map_monitor_norm_to_virtual_desktop(0.0, 0.5, left_mon, vdesk);
        assert_eq!(x0, 0);
        assert!((y0 - 32768).abs() <= 1);
        let (x1, _) = map_monitor_norm_to_virtual_desktop(1.0, 0.5, left_mon, vdesk);
        assert!((x1 - 32768).abs() <= 1);
    }

    #[test]
    fn vigem_xusb_button_mapping_maps_all_standard_buttons() {
        assert_eq!(gamepad_buttons_to_xusb(1 << 0), 0x1000); // A
        assert_eq!(gamepad_buttons_to_xusb(1 << 4), 0x0020); // Back
        assert_eq!(gamepad_buttons_to_xusb(1 << 5), 0x0400); // Guide
        assert_eq!(gamepad_buttons_to_xusb((1 << 6) | (1 << 11)), 0x0011); // Start + DPadUp
        assert_eq!(gamepad_buttons_to_xusb(1 << 7), 0x0040); // LS
        assert_eq!(gamepad_buttons_to_xusb(1 << 8), 0x0080); // RS
        assert_eq!(gamepad_buttons_to_xusb(1 << 9), 0x0100); // LB
        assert_eq!(gamepad_buttons_to_xusb(1 << 10), 0x0200); // RB
    }
}
