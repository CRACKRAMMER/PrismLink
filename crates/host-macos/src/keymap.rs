//! Pure-logic macOS Carbon/HIToolbox keymap and CoreAudio AudioServerPlugIn lock-free SHM ring math.
//! Compiled on ALL operating systems so cross-platform unit tests execute natively on Linux/Windows/macOS CI.

pub const COREAUDIO_SHM_MAGIC: u32 = 0x504C_564D; // "PLVM"
pub const COREAUDIO_SHM_RING_FRAMES: usize = 8192;
pub const COREAUDIO_SHM_HEADER_BYTES: usize = 16;
pub const COREAUDIO_SHM_TOTAL_BYTES: usize =
    COREAUDIO_SHM_HEADER_BYTES + COREAUDIO_SHM_RING_FRAMES * std::mem::size_of::<f32>();

/// Complete USB HID Usage Page `0x07` -> macOS Carbon/HIToolbox Virtual KeyCode table.
/// Covers A–Z, 0–9, punctuation, F1–F20, navigation cluster, complete Numpad, and all 8 Modifiers.
pub fn hid_usage_to_macos_vk(hid: u16) -> Option<u16> {
    match hid {
        // Letters A..Z
        0x04 => Some(0x00), // A
        0x05 => Some(0x0B), // B
        0x06 => Some(0x08), // C
        0x07 => Some(0x02), // D
        0x08 => Some(0x0E), // E
        0x09 => Some(0x03), // F
        0x0A => Some(0x05), // G
        0x0B => Some(0x04), // H
        0x0C => Some(0x22), // I
        0x0D => Some(0x26), // J
        0x0E => Some(0x28), // K
        0x0F => Some(0x25), // L
        0x10 => Some(0x2E), // M
        0x11 => Some(0x2D), // N
        0x12 => Some(0x1F), // O
        0x13 => Some(0x23), // P
        0x14 => Some(0x0C), // Q
        0x15 => Some(0x0F), // R
        0x16 => Some(0x01), // S
        0x17 => Some(0x11), // T
        0x18 => Some(0x20), // U
        0x19 => Some(0x09), // V
        0x1A => Some(0x0D), // W
        0x1B => Some(0x07), // X
        0x1C => Some(0x10), // Y
        0x1D => Some(0x06), // Z
        // Top-row digits 1..9, 0
        0x1E => Some(0x12), // 1
        0x1F => Some(0x13), // 2
        0x20 => Some(0x14), // 3
        0x21 => Some(0x15), // 4
        0x22 => Some(0x17), // 5
        0x23 => Some(0x16), // 6
        0x24 => Some(0x1A), // 7
        0x25 => Some(0x1C), // 8
        0x26 => Some(0x19), // 9
        0x27 => Some(0x1D), // 0
        // Control & punctuation
        0x28 => Some(0x24), // Return
        0x29 => Some(0x35), // Escape
        0x2A => Some(0x33), // Delete / Backspace
        0x2B => Some(0x30), // Tab
        0x2C => Some(0x31), // Space
        0x2D => Some(0x1B), // Minus
        0x2E => Some(0x18), // Equal
        0x2F => Some(0x21), // LeftBracket
        0x30 => Some(0x1E), // RightBracket
        0x31 => Some(0x2A), // Backslash
        0x32 => Some(0x2A), // Non-US Hash -> Backslash
        0x33 => Some(0x29), // Semicolon
        0x34 => Some(0x27), // Quote
        0x35 => Some(0x32), // Grave
        0x36 => Some(0x2B), // Comma
        0x37 => Some(0x2F), // Period
        0x38 => Some(0x2C), // Slash
        0x39 => Some(0x39), // CapsLock
        // Function keys F1..F12
        0x3A => Some(0x7A), // F1
        0x3B => Some(0x78), // F2
        0x3C => Some(0x63), // F3
        0x3D => Some(0x76), // F4
        0x3E => Some(0x60), // F5
        0x3F => Some(0x61), // F6
        0x40 => Some(0x62), // F7
        0x41 => Some(0x64), // F8
        0x42 => Some(0x65), // F9
        0x43 => Some(0x6D), // F10
        0x44 => Some(0x67), // F11
        0x45 => Some(0x6F), // F12
        0x46 => Some(0x69), // PrintScreen / F13
        0x47 => Some(0x6B), // ScrollLock / F14
        0x48 => Some(0x71), // Pause / F15
        // Navigation
        0x49 => Some(0x72), // Help / Insert
        0x4A => Some(0x73), // Home
        0x4B => Some(0x74), // PageUp
        0x4C => Some(0x75), // ForwardDelete
        0x4D => Some(0x77), // End
        0x4E => Some(0x79), // PageDown
        0x4F => Some(0x7C), // RightArrow
        0x50 => Some(0x7B), // LeftArrow
        0x51 => Some(0x7D), // DownArrow
        0x52 => Some(0x7E), // UpArrow
        // Keypad
        0x53 => Some(0x47), // KeypadClear / NumLock
        0x54 => Some(0x4B), // KeypadDivide
        0x55 => Some(0x43), // KeypadMultiply
        0x56 => Some(0x4E), // KeypadMinus
        0x57 => Some(0x45), // KeypadPlus
        0x58 => Some(0x4C), // KeypadEnter
        0x59 => Some(0x53), // Keypad1
        0x5A => Some(0x54), // Keypad2
        0x5B => Some(0x55), // Keypad3
        0x5C => Some(0x56), // Keypad4
        0x5D => Some(0x57), // Keypad5
        0x5E => Some(0x58), // Keypad6
        0x5F => Some(0x59), // Keypad7
        0x60 => Some(0x5B), // Keypad8
        0x61 => Some(0x5C), // Keypad9
        0x62 => Some(0x52), // Keypad0
        0x63 => Some(0x41), // KeypadDecimal
        0x64 => Some(0x0A), // Non-US Backslash (kVK_ISO_Section)
        0x65 => Some(0x6E), // Application / Menu key
        // F13..F20
        0x68 => Some(0x69), // F13
        0x69 => Some(0x6B), // F14
        0x6A => Some(0x71), // F15
        0x6B => Some(0x6A), // F16
        0x6C => Some(0x40), // F17
        0x6D => Some(0x4F), // F18
        0x6E => Some(0x50), // F19
        0x6F => Some(0x5A), // F20
        // All 8 Modifiers
        0xE0 => Some(0x3B), // Control
        0xE1 => Some(0x38), // Shift
        0xE2 => Some(0x3A), // Option
        0xE3 => Some(0x37), // Command
        0xE4 => Some(0x3E), // RightControl
        0xE5 => Some(0x3C), // RightShift
        0xE6 => Some(0x3D), // RightOption
        0xE7 => Some(0x36), // RightCommand
        _ => None,
    }
}

/// Pure-logic helper verifying lock-free SPSC wraparound math shared with `PrismLinkAudioPlugin.c`.
pub fn shm_ring_push_pop_model(
    ring: &mut [f32; COREAUDIO_SHM_RING_FRAMES],
    write_idx: &mut u32,
    read_idx: &mut u32,
    input: &[f32],
    output: &mut [f32],
) {
    for &s in input {
        ring[(*write_idx as usize) % COREAUDIO_SHM_RING_FRAMES] = s;
        *write_idx = write_idx.wrapping_add(1);
    }
    for slot in output.iter_mut() {
        if *read_idx != *write_idx {
            *slot = ring[(*read_idx as usize) % COREAUDIO_SHM_RING_FRAMES];
            *read_idx = read_idx.wrapping_add(1);
        } else {
            *slot = 0.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_hid_vk_table_covers_digits_punctuation_fkeys_numpad_and_right_modifiers() {
        assert_eq!(hid_usage_to_macos_vk(0x04), Some(0x00)); // A
        assert_eq!(hid_usage_to_macos_vk(0x1E), Some(0x12)); // 1
        assert_eq!(hid_usage_to_macos_vk(0x27), Some(0x1D)); // 0
        assert_eq!(hid_usage_to_macos_vk(0x3A), Some(0x7A)); // F1
        assert_eq!(hid_usage_to_macos_vk(0x45), Some(0x6F)); // F12
        assert_eq!(hid_usage_to_macos_vk(0x4C), Some(0x75)); // ForwardDelete
        assert_eq!(hid_usage_to_macos_vk(0x58), Some(0x4C)); // KeypadEnter
        assert_eq!(hid_usage_to_macos_vk(0xE7), Some(0x36)); // RightCommand
    }

    #[test]
    fn coreaudio_shm_ring_wraparound_preserves_exact_f32_samples() {
        let mut ring = [0.0f32; COREAUDIO_SHM_RING_FRAMES];
        let mut w = (COREAUDIO_SHM_RING_FRAMES - 3) as u32;
        let mut r = w;
        let inp = [0.25f32, -0.5, 0.75, -0.125, 0.5];
        let mut out = [0.0f32; 6];
        shm_ring_push_pop_model(&mut ring, &mut w, &mut r, &inp, &mut out);
        assert_eq!(&out[..5], &inp);
        assert_eq!(out[5], 0.0);
        assert_eq!(w, r);
    }
}
