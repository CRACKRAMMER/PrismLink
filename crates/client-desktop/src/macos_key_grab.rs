//! macOS global system shortcut grabber built on Quartz `CGEventTapCreate`.
//!
//! On macOS, `SDL_SetWindowKeyboardGrab` cannot intercept WindowServer-reserved chords such as
//! `Cmd+Space` (Spotlight / Input Source), `Ctrl+Space`, `Cmd+Tab`, `Cmd+H`, `Cmd+Q`, or Mission
//! Control in either Borderless Fullscreen or Exclusive Fullscreen. Installing a session-level
//! `CGEventTap` (`kCGSessionEventTap`, `kCGHeadInsertEventTap`) intercepts those keys BEFORE macOS
//! acts on them, forwards their exact USB HID usage IDs to the remote Host, and exempts
//! PrismLink's own local control hotkeys so the user can never be trapped.

use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

#[cfg(not(target_os = "macos"))]
use crossbeam_channel::{Receiver, Sender};
use serde::{Deserialize, Serialize};

use crate::hotkeys::{HotkeyAction, HotkeyMatcher};

/// Events produced by the macOS `CGEventTap` when global keyboard grab is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapturedMacEvent {
    /// Raw USB HID Usage Page 0x07 key event (before `swap_cmd_ctrl` / `swap_opt_alt` remap).
    Key { hid_usage: u16, pressed: bool },
    /// Local PrismLink escape/control hotkey matched inside the tap (releases remote modifiers).
    Hotkey(HotkeyAction),
    /// Push-to-talk key state change.
    Ptt(bool),
}

/// Live state of macOS global keyboard shortcut interception.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacosKeyGrabStatus {
    /// Non-macOS platform (SDL3 native keyboard grab handles system shortcuts directly).
    NotApplicable,
    /// Accessibility permission granted and Quartz `CGEventTap` is installed.
    Active,
    /// macOS Accessibility permission (`AXIsProcessTrusted`) is not granted yet; system shortcuts
    /// such as `Cmd+Space` and `Cmd+Tab` will be intercepted by macOS until authorized.
    NeedsAccessibilityPermission,
    /// `CGEventTapCreate` failed unexpectedly even though Accessibility appeared granted.
    TapUnavailable,
}

// CoreGraphics `CGEventFlags` modifier masks (from Apple `CGEventTypes.h` & `IOLLEvent.h`).
pub const CG_FLAG_ALPHA_SHIFT: u64 = 0x0001_0000;
pub const CG_FLAG_SHIFT: u64 = 0x0002_0000;
pub const CG_FLAG_CONTROL: u64 = 0x0004_0000;
pub const CG_FLAG_ALTERNATE: u64 = 0x0008_0000;
pub const CG_FLAG_COMMAND: u64 = 0x0010_0000;

// Device-dependent left/right modifier masks in the lower 16 bits of `CGEventFlags`.
pub const NX_DEVICE_LCTL: u64 = 0x0000_0001;
pub const NX_DEVICE_LSHIFT: u64 = 0x0000_0002;
pub const NX_DEVICE_RSHIFT: u64 = 0x0000_0004;
pub const NX_DEVICE_LCMD: u64 = 0x0000_0008;
pub const NX_DEVICE_RCMD: u64 = 0x0000_0010;
pub const NX_DEVICE_LALT: u64 = 0x0000_0020;
pub const NX_DEVICE_RALT: u64 = 0x0000_0040;
pub const NX_DEVICE_RCTL: u64 = 0x0000_2000;

/// Map macOS Carbon virtual keycodes (`CGKeyCode` / `kVK_*`) to USB HID Usage Page 0x07 codes
/// (identical to SDL3 `Scancode` values used over the PrismLink input wire protocol).
pub fn cg_keycode_to_hid_usage(cg_keycode: u16) -> Option<u16> {
    let hid = match cg_keycode {
        0x00 => 0x04, // kVK_ANSI_A
        0x01 => 0x16, // kVK_ANSI_S
        0x02 => 0x07, // kVK_ANSI_D
        0x03 => 0x09, // kVK_ANSI_F
        0x04 => 0x0B, // kVK_ANSI_H
        0x05 => 0x0A, // kVK_ANSI_G
        0x06 => 0x1D, // kVK_ANSI_Z
        0x07 => 0x1B, // kVK_ANSI_X
        0x08 => 0x06, // kVK_ANSI_C
        0x09 => 0x19, // kVK_ANSI_V
        0x0A => 0x64, // kVK_ISO_Section (Non-US Backslash)
        0x0B => 0x05, // kVK_ANSI_B
        0x0C => 0x14, // kVK_ANSI_Q
        0x0D => 0x1A, // kVK_ANSI_W
        0x0E => 0x08, // kVK_ANSI_E
        0x0F => 0x15, // kVK_ANSI_R
        0x10 => 0x1C, // kVK_ANSI_Y
        0x11 => 0x17, // kVK_ANSI_T
        0x12 => 0x1E, // kVK_ANSI_1
        0x13 => 0x1F, // kVK_ANSI_2
        0x14 => 0x20, // kVK_ANSI_3
        0x15 => 0x21, // kVK_ANSI_4
        0x16 => 0x23, // kVK_ANSI_6
        0x17 => 0x22, // kVK_ANSI_5
        0x18 => 0x2E, // kVK_ANSI_Equal
        0x19 => 0x26, // kVK_ANSI_9
        0x1A => 0x24, // kVK_ANSI_7
        0x1B => 0x2D, // kVK_ANSI_Minus
        0x1C => 0x25, // kVK_ANSI_8
        0x1D => 0x27, // kVK_ANSI_0
        0x1E => 0x30, // kVK_ANSI_RightBracket
        0x1F => 0x12, // kVK_ANSI_O
        0x20 => 0x18, // kVK_ANSI_U
        0x21 => 0x2F, // kVK_ANSI_LeftBracket
        0x22 => 0x0C, // kVK_ANSI_I
        0x23 => 0x13, // kVK_ANSI_P
        0x24 => 0x28, // kVK_Return
        0x25 => 0x0F, // kVK_ANSI_L
        0x26 => 0x0D, // kVK_ANSI_J
        0x27 => 0x34, // kVK_ANSI_Quote
        0x28 => 0x0E, // kVK_ANSI_K
        0x29 => 0x33, // kVK_ANSI_Semicolon
        0x2A => 0x31, // kVK_ANSI_Backslash
        0x2B => 0x36, // kVK_ANSI_Comma
        0x2C => 0x38, // kVK_ANSI_Slash
        0x2D => 0x11, // kVK_ANSI_N
        0x2E => 0x10, // kVK_ANSI_M
        0x2F => 0x37, // kVK_ANSI_Period
        0x30 => 0x2B, // kVK_Tab
        0x31 => 0x2C, // kVK_Space
        0x32 => 0x35, // kVK_ANSI_Grave
        0x33 => 0x2A, // kVK_Delete (Backspace)
        0x35 => 0x29, // kVK_Escape
        0x36 => 0xE7, // kVK_RightCommand -> Right GUI
        0x37 => 0xE3, // kVK_Command -> Left GUI
        0x38 => 0xE1, // kVK_Shift -> Left Shift
        0x39 => 0x39, // kVK_CapsLock
        0x3A => 0xE2, // kVK_Option -> Left Alt
        0x3B => 0xE0, // kVK_Control -> Left Ctrl
        0x3C => 0xE5, // kVK_RightShift -> Right Shift
        0x3D => 0xE6, // kVK_RightOption -> Right Alt
        0x3E => 0xE4, // kVK_RightControl -> Right Ctrl
        0x41 => 0x63, // kVK_ANSI_KeypadDecimal
        0x43 => 0x55, // kVK_ANSI_KeypadMultiply
        0x45 => 0x57, // kVK_ANSI_KeypadPlus
        0x47 => 0x53, // kVK_ANSI_KeypadClear / NumLock
        0x4B => 0x54, // kVK_ANSI_KeypadDivide
        0x4C => 0x58, // kVK_ANSI_KeypadEnter
        0x4E => 0x56, // kVK_ANSI_KeypadMinus
        0x51 => 0x67, // kVK_ANSI_KeypadEquals
        0x52 => 0x62, // kVK_ANSI_Keypad0
        0x53 => 0x59, // kVK_ANSI_Keypad1
        0x54 => 0x5A, // kVK_ANSI_Keypad2
        0x55 => 0x5B, // kVK_ANSI_Keypad3
        0x56 => 0x5C, // kVK_ANSI_Keypad4
        0x57 => 0x5D, // kVK_ANSI_Keypad5
        0x58 => 0x5E, // kVK_ANSI_Keypad6
        0x59 => 0x5F, // kVK_ANSI_Keypad7
        0x5B => 0x60, // kVK_ANSI_Keypad8
        0x5C => 0x61, // kVK_ANSI_Keypad9
        0x5D => 0x89, // kVK_JIS_Yen
        0x5E => 0x87, // kVK_JIS_Underscore
        0x5F => 0x85, // kVK_JIS_KeypadComma
        0x60 => 0x3E, // kVK_F5
        0x61 => 0x3F, // kVK_F6
        0x62 => 0x40, // kVK_F7
        0x63 => 0x3C, // kVK_F3
        0x64 => 0x41, // kVK_F8
        0x65 => 0x42, // kVK_F9
        0x67 => 0x44, // kVK_F11
        0x69 => 0x46, // kVK_F13 / PrintScreen
        0x6A => 0x6B, // kVK_F16
        0x6B => 0x47, // kVK_F14 / ScrollLock
        0x6D => 0x43, // kVK_F10
        0x6E => 0x65, // Application / Menu key on external PC keyboards
        0x6F => 0x45, // kVK_F12
        0x71 => 0x48, // kVK_F15 / Pause
        0x72 => 0x49, // kVK_Help / Insert
        0x73 => 0x4A, // kVK_Home
        0x74 => 0x4B, // kVK_PageUp
        0x75 => 0x4C, // kVK_ForwardDelete
        0x76 => 0x3D, // kVK_F4
        0x77 => 0x4D, // kVK_End
        0x78 => 0x3B, // kVK_F2
        0x79 => 0x4E, // kVK_PageDown
        0x7A => 0x3A, // kVK_F1
        0x7B => 0x50, // kVK_LeftArrow
        0x7C => 0x4F, // kVK_RightArrow
        0x7D => 0x51, // kVK_DownArrow
        0x7E => 0x52, // kVK_UpArrow
        _ => return None,
    };
    Some(hid)
}

/// Determine whether a `kCGEventFlagsChanged` modifier keycode transitioned to pressed (`true`)
/// or released (`false`) using per-modifier-pair device-dependent left/right bits with generic
/// fallback (so synthetic/Karabiner events with only one pair's device bit never falsely report
/// another modifier as released).
pub fn resolve_modifier_pressed(cg_keycode: u16, flags: u64) -> Option<bool> {
    let pressed = match cg_keycode {
        0x3B => {
            if (flags & (NX_DEVICE_LCTL | NX_DEVICE_RCTL)) != 0 {
                (flags & NX_DEVICE_LCTL) != 0
            } else {
                (flags & CG_FLAG_CONTROL) != 0
            }
        }
        0x3E => {
            if (flags & (NX_DEVICE_LCTL | NX_DEVICE_RCTL)) != 0 {
                (flags & NX_DEVICE_RCTL) != 0
            } else {
                (flags & CG_FLAG_CONTROL) != 0
            }
        }
        0x38 => {
            if (flags & (NX_DEVICE_LSHIFT | NX_DEVICE_RSHIFT)) != 0 {
                (flags & NX_DEVICE_LSHIFT) != 0
            } else {
                (flags & CG_FLAG_SHIFT) != 0
            }
        }
        0x3C => {
            if (flags & (NX_DEVICE_LSHIFT | NX_DEVICE_RSHIFT)) != 0 {
                (flags & NX_DEVICE_RSHIFT) != 0
            } else {
                (flags & CG_FLAG_SHIFT) != 0
            }
        }
        0x3A => {
            if (flags & (NX_DEVICE_LALT | NX_DEVICE_RALT)) != 0 {
                (flags & NX_DEVICE_LALT) != 0
            } else {
                (flags & CG_FLAG_ALTERNATE) != 0
            }
        }
        0x3D => {
            if (flags & (NX_DEVICE_LALT | NX_DEVICE_RALT)) != 0 {
                (flags & NX_DEVICE_RALT) != 0
            } else {
                (flags & CG_FLAG_ALTERNATE) != 0
            }
        }
        0x37 => {
            if (flags & (NX_DEVICE_LCMD | NX_DEVICE_RCMD)) != 0 {
                (flags & NX_DEVICE_LCMD) != 0
            } else {
                (flags & CG_FLAG_COMMAND) != 0
            }
        }
        0x36 => {
            if (flags & (NX_DEVICE_LCMD | NX_DEVICE_RCMD)) != 0 {
                (flags & NX_DEVICE_RCMD) != 0
            } else {
                (flags & CG_FLAG_COMMAND) != 0
            }
        }
        0x39 => (flags & CG_FLAG_ALPHA_SHIFT) != 0,
        _ => return None,
    };
    Some(pressed)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawMacKeyKind {
    KeyDown { repeat: bool },
    KeyUp,
    FlagsChanged,
}

/// Tracking state for keys whose `KeyDown` was selectively swallowed by the macOS `CGEventTap`
/// so their matching `KeyUp` is also swallowed cleanly even if modifiers were released first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SwallowedKeyMode {
    None = 0,
    ForwardedSystemKey = 1,
    LocalEscapeHotkey = 2,
}

impl SwallowedKeyMode {
    pub fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::ForwardedSystemKey,
            2 => Self::LocalEscapeHotkey,
            _ => Self::None,
        }
    }
}

/// Returns `true` when `(cg_keycode, flags)` is a macOS WindowServer / Cocoa system-reserved
/// shortcut chord that macOS would hijack before SDL3 can deliver it.
///
/// Ordinary typing (`a-z`, `0-9`, `Enter`, `Backspace`, `Space`, `Tab`, `Arrows`, `Ctrl+C/V`,
/// `Cmd+C/V/A/Z`, etc.) returns `false` so it flows natively through SDL3 `Event::KeyDown/KeyUp`
/// without ever risking global keyboard blackout.
pub fn is_macos_system_shortcut(cg_keycode: u16, flags: u64) -> bool {
    let ctrl = (flags & CG_FLAG_CONTROL) != 0;
    let alt = (flags & CG_FLAG_ALTERNATE) != 0;
    let shift = (flags & CG_FLAG_SHIFT) != 0;
    let cmd = (flags & CG_FLAG_COMMAND) != 0;

    match cg_keycode {
        // Spotlight / Input Source switching: Cmd+Space, Ctrl+Space, Opt+Space, Cmd+Opt+Space
        0x31 => cmd || ctrl || alt,
        // App Switcher (Cmd+Tab / Cmd+Shift+Tab) & Window Switcher (Cmd+` / Cmd+Shift+`)
        0x30 | 0x32 => cmd,
        // Hide App (Cmd+H / Cmd+Opt+H), Minimize (Cmd+M / Cmd+Opt+M), Quit / Lock (Cmd+Q / Cmd+Ctrl+Q)
        0x04 | 0x2E | 0x0C => cmd,
        // Force Quit (Cmd+Opt+Esc)
        0x35 => cmd && alt,
        // Dock Auto-Hide (Cmd+Opt+D)
        0x02 => cmd && alt,
        // Mission Control / Spaces switching (Ctrl+Up/Down/Left/Right)
        0x7B..=0x7E => ctrl && !cmd && !alt,
        // Show Desktop (F11 or Cmd+F3)
        0x67 => true,
        0x63 => cmd,
        // macOS Screenshot chords (Cmd+Shift+3 / 4 / 5)
        0x14 | 0x15 | 0x17 => cmd && shift,
        _ => false,
    }
}

/// Pure, unit-testable selective classifier invoked from the macOS `CGEventTap` callback whenever
/// system-shortcut capture is active.
///
/// - **NEVER swallows `FlagsChanged`**: WindowServer, Cocoa, and SDL3 stay 100% synchronized on
///   modifier state and SDL3 natively forwards all modifier press/release transitions.
/// - **Selectively intercepts ONLY macOS OS-reserved system chords and PrismLink local escape
///   hotkeys**: all ordinary keys return `(false, None, [])` and pass straight through to SDL3!
/// - Returns `(swallow_from_macos, new_swallowed_mode_for_keycode, emitted_events)`.
pub fn classify_macos_cg_event_selective(
    kind: RawMacKeyKind,
    cg_keycode: u16,
    flags: u64,
    prev_swallowed: SwallowedKeyMode,
    hotkeys: &HotkeyMatcher,
) -> (bool, Option<SwallowedKeyMode>, Vec<CapturedMacEvent>) {
    let Some(hid) = cg_keycode_to_hid_usage(cg_keycode) else {
        // Unknown hardware/media key (e.g. brightness/volume): leave untouched for macOS.
        return (false, None, Vec::new());
    };

    let ctrl = (flags & CG_FLAG_CONTROL) != 0;
    let alt = (flags & CG_FLAG_ALTERNATE) != 0;
    let shift = (flags & CG_FLAG_SHIFT) != 0;
    let super_key = (flags & CG_FLAG_COMMAND) != 0;

    match kind {
        RawMacKeyKind::KeyDown { repeat } => {
            if let Some(action) = hotkeys.match_action_hid(hid, ctrl, alt, shift, super_key) {
                let mut out = Vec::new();
                if !repeat {
                    out.push(CapturedMacEvent::Hotkey(action));
                }
                return (true, Some(SwallowedKeyMode::LocalEscapeHotkey), out);
            }
            if is_macos_system_shortcut(cg_keycode, flags)
                || prev_swallowed == SwallowedKeyMode::ForwardedSystemKey
            {
                return (
                    true,
                    Some(SwallowedKeyMode::ForwardedSystemKey),
                    vec![CapturedMacEvent::Key {
                        hid_usage: hid,
                        pressed: true,
                    }],
                );
            }
            // All ordinary keys pass untouched to native SDL3 `Event::KeyDown`.
            (false, None, Vec::new())
        }
        RawMacKeyKind::KeyUp => match prev_swallowed {
            SwallowedKeyMode::ForwardedSystemKey => (
                true,
                Some(SwallowedKeyMode::None),
                vec![CapturedMacEvent::Key {
                    hid_usage: hid,
                    pressed: false,
                }],
            ),
            SwallowedKeyMode::LocalEscapeHotkey => (true, Some(SwallowedKeyMode::None), Vec::new()),
            SwallowedKeyMode::None => (false, None, Vec::new()),
        },
        RawMacKeyKind::FlagsChanged => {
            // Never swallow modifier transitions: keep macOS WindowServer and SDL3 modifier state
            // 100% consistent so ordinary typing and modifier combos never desync or blackhole.
            (false, None, Vec::new())
        }
    }
}

/// Convenience wrapper for stateless call sites / tests.
pub fn classify_macos_cg_event(
    kind: RawMacKeyKind,
    cg_keycode: u16,
    flags: u64,
    hotkeys: &HotkeyMatcher,
) -> (bool, Vec<CapturedMacEvent>) {
    let (swallow, _mode, evs) =
        classify_macos_cg_event_selective(kind, cg_keycode, flags, SwallowedKeyMode::None, hotkeys);
    (swallow, evs)
}

/// Persisted macOS Accessibility grant marker used to automatically detect and clear stale
/// ad-hoc TCC entries when the app binary changes across upgrades or reinstalls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MacosTccMarker {
    pub exe_fingerprint: String,
    pub was_granted: bool,
}

/// Compute a fast, deterministic fingerprint of the executable (`version:len:mtime_ns`) so
/// binary replacements/upgrades are detected without launching external subprocesses.
pub fn compute_exe_fingerprint_for_path(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime_ns = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some(format!(
        "{}:{}:{}",
        env!("CARGO_PKG_VERSION"),
        meta.len(),
        mtime_ns
    ))
}

/// Pure transition function for macOS TCC stale-entry auto-cleanup.
/// Returns `(should_auto_reset_tcc, next_marker)`:
/// - When `currently_trusted == true`: records `was_granted = true` for `current_fp`.
/// - When `currently_trusted == false` and the previous marker had `was_granted == true` for a
///   *different* binary fingerprint: flags `should_auto_reset_tcc = true` once and flips
///   `was_granted = false` so the auto-reset never loops.
pub fn evaluate_tcc_marker(
    prev: Option<&MacosTccMarker>,
    current_fp: &str,
    currently_trusted: bool,
) -> (bool, MacosTccMarker) {
    if currently_trusted {
        return (
            false,
            MacosTccMarker {
                exe_fingerprint: current_fp.to_owned(),
                was_granted: true,
            },
        );
    }
    let stale_after_upgrade =
        prev.is_some_and(|m| m.was_granted && m.exe_fingerprint != current_fp);
    (
        stale_after_upgrade,
        MacosTccMarker {
            exe_fingerprint: current_fp.to_owned(),
            was_granted: false,
        },
    )
}

#[cfg(target_os = "macos")]
fn tcc_marker_path() -> Option<PathBuf> {
    prismlink_client_core::default_client_settings_path()
        .parent()
        .map(|p| p.join("macos_tcc_accessibility.json"))
}

#[cfg(not(target_os = "macos"))]
#[allow(dead_code)]
fn tcc_marker_path() -> Option<PathBuf> {
    prismlink_client_core::default_client_settings_path()
        .parent()
        .map(|p| p.join("macos_tcc_accessibility.json"))
}

/// Check macOS Accessibility permission without triggering a system dialog.
/// On macOS, automatically clears a stale TCC entry once if the app binary changed after a
/// previous grant (e.g. migrating from an ad-hoc build to a certificate-signed release).
pub fn is_macos_accessibility_trusted() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_impl::check_accessibility_with_stale_cleanup()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Prompt macOS to display the Accessibility permission dialog (and open System Settings as a
/// reliable fallback on macOS Ventura / Sonoma / Sequoia / Tahoe).
pub fn request_macos_accessibility_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_impl::prompt_accessibility_permission()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// Clear any stale ad-hoc CDHash Accessibility TCC entry for `com.crackrammer.prismlink`
/// (e.g. after upgrading `PrismLink.app` across ad-hoc signed releases) and re-prompt macOS
/// Accessibility authorization cleanly.
pub fn reset_and_request_macos_accessibility_permission() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_impl::reset_and_prompt_accessibility_permission()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

#[cfg(target_os = "macos")]
mod macos_impl {
    use std::ffi::c_void;
    use std::process::Command;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU8, AtomicU64, Ordering};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use crossbeam_channel::{Receiver, Sender};
    use tracing::{info, warn};

    use super::{
        CapturedMacEvent, MacosKeyGrabStatus, MacosTccMarker, RawMacKeyKind, SwallowedKeyMode,
        classify_macos_cg_event_selective, compute_exe_fingerprint_for_path, evaluate_tcc_marker,
        tcc_marker_path,
    };
    use crate::hotkeys::HotkeyMatcher;

    type CFTypeRef = *const c_void;
    type CFAllocatorRef = *const c_void;
    type CFMachPortRef = *mut c_void;
    type CFRunLoopSourceRef = *mut c_void;
    type CFRunLoopRef = *mut c_void;
    type CFStringRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFBooleanRef = *const c_void;
    type CGEventTapProxy = *mut c_void;
    type CGEventRef = *mut c_void;
    type CGEventType = u32;
    type CGEventMask = u64;
    type CGEventFlags = u64;
    type CGEventField = u32;

    type CGEventTapCallBack = unsafe extern "C" fn(
        proxy: CGEventTapProxy,
        event_type: CGEventType,
        event: CGEventRef,
        user_info: *mut c_void,
    ) -> CGEventRef;

    const K_CG_SESSION_EVENT_TAP: u32 = 1;
    const K_CG_HEAD_INSERT_EVENT_TAP: u32 = 0;
    const K_CG_EVENT_TAP_OPTION_DEFAULT: u32 = 0;

    const K_CG_EVENT_KEY_DOWN: CGEventType = 10;
    const K_CG_EVENT_KEY_UP: CGEventType = 11;
    const K_CG_EVENT_FLAGS_CHANGED: CGEventType = 12;
    const K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT: CGEventType = 0xFFFF_FFFE;
    const K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT: CGEventType = 0xFFFF_FFFF;

    const K_CG_KEYBOARD_EVENT_AUTOREPEAT: CGEventField = 8;
    const K_CG_KEYBOARD_EVENT_KEYCODE: CGEventField = 9;

    unsafe extern "C" {
        static kCFRunLoopCommonModes: CFStringRef;
        static kCFRunLoopDefaultMode: CFStringRef;
        static kCFBooleanTrue: CFBooleanRef;
        static kCFTypeDictionaryKeyCallBacks: u8;
        static kCFTypeDictionaryValueCallBacks: u8;
        static kAXTrustedCheckOptionPrompt: CFStringRef;

        pub fn AXIsProcessTrusted() -> u8;
        fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> u8;

        fn CFDictionaryCreate(
            allocator: CFAllocatorRef,
            keys: *const *const c_void,
            values: *const *const c_void,
            num_values: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFDictionaryRef;
        fn CFMachPortCreateRunLoopSource(
            allocator: CFAllocatorRef,
            port: CFMachPortRef,
            order: isize,
        ) -> CFRunLoopSourceRef;
        fn CFMachPortInvalidate(port: CFMachPortRef);
        fn CFRunLoopGetCurrent() -> CFRunLoopRef;
        fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
        fn CFRunLoopRemoveSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
        fn CFRunLoopRunInMode(
            mode: CFStringRef,
            seconds: f64,
            return_after_source_handled: u8,
        ) -> i32;
        fn CFRunLoopStop(rl: CFRunLoopRef);
        fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
        fn CFRelease(cf: CFTypeRef);

        fn CGEventTapCreate(
            tap: u32,
            place: u32,
            options: u32,
            events_of_interest: CGEventMask,
            callback: CGEventTapCallBack,
            user_info: *mut c_void,
        ) -> CFMachPortRef;
        fn CGEventTapEnable(tap: CFMachPortRef, enable: u8);
        fn CGEventGetIntegerValueField(event: CGEventRef, field: CGEventField) -> i64;
        fn CGEventGetFlags(event: CGEventRef) -> CGEventFlags;
    }

    const BUNDLE_ID: &str = "com.crackrammer.prismlink";

    fn cached_exe_fingerprint() -> String {
        static FP: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        FP.get_or_init(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| compute_exe_fingerprint_for_path(&p))
                .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned())
        })
        .clone()
    }

    fn load_tcc_marker() -> Option<MacosTccMarker> {
        let path = tcc_marker_path()?;
        let bytes = std::fs::read(path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    fn save_tcc_marker(marker: &MacosTccMarker) {
        let Some(path) = tcc_marker_path() else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_vec(marker) {
            let _ = std::fs::write(path, json);
        }
    }

    fn run_tccutil_reset_accessibility() {
        let _ = Command::new("/usr/bin/tccutil")
            .args(["reset", "Accessibility", BUNDLE_ID])
            .status();
    }

    fn marker_cache() -> &'static std::sync::Mutex<Option<MacosTccMarker>> {
        static LAST_SAVED: std::sync::OnceLock<std::sync::Mutex<Option<MacosTccMarker>>> =
            std::sync::OnceLock::new();
        LAST_SAVED.get_or_init(|| std::sync::Mutex::new(load_tcc_marker()))
    }

    fn persist_marker_cached(marker: MacosTccMarker) {
        let mut guard = marker_cache().lock().unwrap();
        if guard.as_ref() != Some(&marker) {
            save_tcc_marker(&marker);
            *guard = Some(marker);
        }
    }

    pub fn check_accessibility_with_stale_cleanup() -> bool {
        let trusted = unsafe { AXIsProcessTrusted() != 0 };
        let fp = cached_exe_fingerprint();
        let mut guard = marker_cache().lock().unwrap();
        let (should_reset, next_marker) = evaluate_tcc_marker(guard.as_ref(), &fp, trusted);
        if should_reset {
            info!(
                bundle_id = BUNDLE_ID,
                "Binary changed after previous macOS Accessibility grant; auto-resetting stale TCC entry"
            );
            run_tccutil_reset_accessibility();
        }
        if guard.as_ref() != Some(&next_marker) {
            save_tcc_marker(&next_marker);
            *guard = Some(next_marker);
        }
        trusted
    }

    pub fn prompt_accessibility_permission() -> bool {
        if check_accessibility_with_stale_cleanup() {
            return true;
        }
        // When `AXIsProcessTrusted()` is false and the user explicitly clicks Grant, clear any
        // broken/stale Accessibility TCC entry (e.g. ghost toggle left behind by an older ad-hoc
        // release) before prompting so macOS cleanly binds the current bundle signature on first try.
        run_tccutil_reset_accessibility();
        persist_marker_cached(MacosTccMarker {
            exe_fingerprint: cached_exe_fingerprint(),
            was_granted: false,
        });
        let trusted = unsafe {
            let keys = [kAXTrustedCheckOptionPrompt];
            let values = [kCFBooleanTrue];
            let dict = CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                1,
                &raw const kCFTypeDictionaryKeyCallBacks as *const c_void,
                &raw const kCFTypeDictionaryValueCallBacks as *const c_void,
            );
            if !dict.is_null() {
                let ok = AXIsProcessTrustedWithOptions(dict) != 0;
                CFRelease(dict);
                ok
            } else {
                AXIsProcessTrusted() != 0
            }
        };
        if trusted {
            persist_marker_cached(MacosTccMarker {
                exe_fingerprint: cached_exe_fingerprint(),
                was_granted: true,
            });
        } else {
            let _ = Command::new("/usr/bin/open")
                .arg(
                    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
                )
                .status();
        }
        trusted
    }

    pub fn reset_and_prompt_accessibility_permission() -> bool {
        run_tccutil_reset_accessibility();
        persist_marker_cached(MacosTccMarker {
            exe_fingerprint: cached_exe_fingerprint(),
            was_granted: false,
        });
        prompt_accessibility_permission()
    }

    struct TapContext {
        active: Arc<AtomicBool>,
        swallowed_keys: Arc<[AtomicU8; 256]>,
        logged_first_intercept: AtomicBool,
        tap_disabled_events: AtomicU64,
        dropped_events: AtomicU64,
        tap_port: AtomicPtr<c_void>,
        tx: Sender<CapturedMacEvent>,
        hotkeys: HotkeyMatcher,
    }

    unsafe extern "C" fn event_tap_callback(
        _proxy: CGEventTapProxy,
        event_type: CGEventType,
        event: CGEventRef,
        user_info: *mut c_void,
    ) -> CGEventRef {
        if user_info.is_null() {
            return event;
        }
        let ctx = unsafe { &*(user_info as *const TapContext) };

        if event_type == K_CG_EVENT_TAP_DISABLED_BY_TIMEOUT
            || event_type == K_CG_EVENT_TAP_DISABLED_BY_USER_INPUT
        {
            // Keep macOS HID Mach-port callback 100% lock-free (zero synchronous `tracing` I/O!).
            ctx.tap_disabled_events.fetch_add(1, Ordering::Relaxed);
            let port = ctx.tap_port.load(Ordering::Acquire);
            if !port.is_null() {
                unsafe { CGEventTapEnable(port, 1) };
            }
            return event;
        }

        if !ctx.active.load(Ordering::Acquire) {
            return event;
        }

        let kind = match event_type {
            K_CG_EVENT_KEY_DOWN => {
                let repeat =
                    unsafe { CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_AUTOREPEAT) }
                        != 0;
                RawMacKeyKind::KeyDown { repeat }
            }
            K_CG_EVENT_KEY_UP => RawMacKeyKind::KeyUp,
            K_CG_EVENT_FLAGS_CHANGED => RawMacKeyKind::FlagsChanged,
            _ => return event,
        };

        let raw_keycode =
            unsafe { CGEventGetIntegerValueField(event, K_CG_KEYBOARD_EVENT_KEYCODE) };
        if !(0..=u16::MAX as i64).contains(&raw_keycode) {
            return event;
        }
        let keycode = raw_keycode as u16;
        let flags = unsafe { CGEventGetFlags(event) };
        let prev_mode = if (keycode as usize) < ctx.swallowed_keys.len() {
            SwallowedKeyMode::from_u8(ctx.swallowed_keys[keycode as usize].load(Ordering::Acquire))
        } else {
            SwallowedKeyMode::None
        };

        let (swallow, next_mode, events) =
            classify_macos_cg_event_selective(kind, keycode, flags, prev_mode, &ctx.hotkeys);
        if let Some(m) = next_mode
            && (keycode as usize) < ctx.swallowed_keys.len()
        {
            ctx.swallowed_keys[keycode as usize].store(m as u8, Ordering::Release);
        }
        if swallow {
            ctx.logged_first_intercept.store(true, Ordering::Relaxed);
        }
        for ev in events {
            if ctx.tx.try_send(ev).is_err() {
                ctx.dropped_events.fetch_add(1, Ordering::Relaxed);
            }
        }
        if swallow { std::ptr::null_mut() } else { event }
    }

    struct SendRunLoop(CFRunLoopRef);
    unsafe impl Send for SendRunLoop {}

    pub struct MacosKeyGrabber {
        active: Arc<AtomicBool>,
        swallowed_keys: Arc<[AtomicU8; 256]>,
        stop_requested: Arc<AtomicBool>,
        rx: Receiver<CapturedMacEvent>,
        tx: Sender<CapturedMacEvent>,
        hotkeys: HotkeyMatcher,
        runloop: Arc<std::sync::Mutex<Option<SendRunLoop>>>,
        thread: Option<JoinHandle<()>>,
        status: MacosKeyGrabStatus,
        last_retry_at: Option<Instant>,
    }

    impl MacosKeyGrabber {
        pub fn new(hotkeys: HotkeyMatcher) -> Self {
            let (tx, rx) = crossbeam_channel::bounded(512);
            let mut grabber = Self {
                active: Arc::new(AtomicBool::new(false)),
                swallowed_keys: Arc::new(std::array::from_fn(|_| AtomicU8::new(0))),
                stop_requested: Arc::new(AtomicBool::new(false)),
                rx,
                tx,
                hotkeys,
                runloop: Arc::new(std::sync::Mutex::new(None)),
                thread: None,
                status: MacosKeyGrabStatus::NeedsAccessibilityPermission,
                last_retry_at: None,
            };
            grabber.try_install_tap();
            grabber
        }

        pub fn status(&self) -> MacosKeyGrabStatus {
            self.status
        }

        pub fn is_capturing(&self) -> bool {
            self.status == MacosKeyGrabStatus::Active && self.active.load(Ordering::Acquire)
        }

        pub fn set_active(&mut self, want_active: bool) {
            let retry_due = self
                .last_retry_at
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(2));
            // Only auto-retry on the 2s timer while waiting for Accessibility permission
            // (which is a cheap non-blocking `AXIsProcessTrusted()` check). Once `TapUnavailable`
            // (e.g. Secure Event Input active), avoid spawning/blocking a thread every 2s on the
            // SDL render thread — retry explicitly on `refresh_now()` (FocusGained / HUD click).
            if want_active
                && self.status == MacosKeyGrabStatus::NeedsAccessibilityPermission
                && retry_due
            {
                self.try_install_tap();
            }
            let effective = want_active && self.status == MacosKeyGrabStatus::Active;
            self.active.store(effective, Ordering::Release);
            if !effective {
                for slot in self.swallowed_keys.iter() {
                    slot.store(0, Ordering::Release);
                }
            }
        }

        pub fn try_drain(&self) -> impl Iterator<Item = CapturedMacEvent> + '_ {
            self.rx.try_iter()
        }

        pub fn refresh_now(&mut self) {
            if self.status != MacosKeyGrabStatus::Active {
                self.last_retry_at = None;
                self.try_install_tap();
            }
        }

        fn try_install_tap(&mut self) {
            self.last_retry_at = Some(Instant::now());
            if self.thread.is_some() {
                return;
            }
            if !check_accessibility_with_stale_cleanup() {
                self.status = MacosKeyGrabStatus::NeedsAccessibilityPermission;
                return;
            }

            // Allocate per-attempt stop flag & runloop slot so a slow timed-out thread can never
            // be revived by a subsequent retry or overwrite the active thread's runloop handle.
            let active = Arc::clone(&self.active);
            let swallowed_keys = Arc::clone(&self.swallowed_keys);
            let attempt_stop = Arc::new(AtomicBool::new(false));
            let stop_requested = Arc::clone(&attempt_stop);
            let attempt_runloop = Arc::new(std::sync::Mutex::new(None));
            let runloop_slot = Arc::clone(&attempt_runloop);
            let tx = self.tx.clone();
            let hotkeys = self.hotkeys.clone();
            let (ready_tx, ready_rx) = crossbeam_channel::bounded::<bool>(1);

            match std::thread::Builder::new()
                .name("prismlink-macos-keytap".into())
                .spawn(move || {
                    let ctx = Box::new(TapContext {
                        active,
                        swallowed_keys,
                        logged_first_intercept: AtomicBool::new(false),
                        tap_disabled_events: AtomicU64::new(0),
                        dropped_events: AtomicU64::new(0),
                        tap_port: AtomicPtr::new(std::ptr::null_mut()),
                        tx,
                        hotkeys,
                    });
                    let ctx_ptr = Box::into_raw(ctx);
                    // Only listen to KeyDown & KeyUp — leave `kCGEventFlagsChanged` untouched so
                    // WindowServer, Cocoa, and SDL3 keep 100% accurate modifier state natively.
                    let mask: CGEventMask =
                        (1u64 << K_CG_EVENT_KEY_DOWN) | (1u64 << K_CG_EVENT_KEY_UP);
                    let tap = unsafe {
                        CGEventTapCreate(
                            K_CG_SESSION_EVENT_TAP,
                            K_CG_HEAD_INSERT_EVENT_TAP,
                            K_CG_EVENT_TAP_OPTION_DEFAULT,
                            mask,
                            event_tap_callback,
                            ctx_ptr as *mut c_void,
                        )
                    };
                    if tap.is_null() {
                        unsafe {
                            drop(Box::from_raw(ctx_ptr));
                        }
                        let _ = ready_tx.send(false);
                        return;
                    }
                    unsafe {
                        (*ctx_ptr).tap_port.store(tap, Ordering::Release);
                    }

                    let source = unsafe { CFMachPortCreateRunLoopSource(std::ptr::null(), tap, 0) };
                    if source.is_null() {
                        unsafe {
                            CFMachPortInvalidate(tap);
                            CFRelease(tap as CFTypeRef);
                            drop(Box::from_raw(ctx_ptr));
                        }
                        let _ = ready_tx.send(false);
                        return;
                    }

                    let rl = unsafe { CFRunLoopGetCurrent() };
                    unsafe {
                        let _ = CFRetain(rl as CFTypeRef);
                        if let Ok(mut guard) = runloop_slot.lock() {
                            *guard = Some(SendRunLoop(rl));
                        }
                        CFRunLoopAddSource(rl, source, kCFRunLoopCommonModes);
                        CGEventTapEnable(tap, 1);
                    }
                    let _ = ready_tx.send(true);

                    // Bounded-slice runloop prevents any startup/shutdown race where `CFRunLoopStop`
                    // arrives before `CFRunLoopRun` starts or after a `recv_timeout` abort.
                    while !stop_requested.load(Ordering::Acquire) {
                        unsafe {
                            CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.25, 0);
                        }
                    }

                    unsafe {
                        CGEventTapEnable(tap, 0);
                        CFRunLoopRemoveSource(rl, source, kCFRunLoopCommonModes);
                        CFMachPortInvalidate(tap);
                        CFRelease(source as CFTypeRef);
                        CFRelease(tap as CFTypeRef);
                        if let Ok(mut guard) = runloop_slot.lock() {
                            *guard = None;
                        }
                        CFRelease(rl as CFTypeRef);
                        drop(Box::from_raw(ctx_ptr));
                    }
                }) {
                Ok(handle) => {
                    if ready_rx
                        .recv_timeout(Duration::from_millis(250))
                        .unwrap_or(false)
                    {
                        self.stop_requested = attempt_stop;
                        self.runloop = attempt_runloop;
                        self.thread = Some(handle);
                        self.status = MacosKeyGrabStatus::Active;
                        info!(
                            "macOS Quartz CGEventTap installed for global system shortcut capture"
                        );
                    } else {
                        // Signal async teardown ONLY on this attempt's isolated stop flag/runloop
                        // so a future retry cannot reset `stop_requested` for the slow thread.
                        attempt_stop.store(true, Ordering::Release);
                        if let Ok(guard) = attempt_runloop.lock()
                            && let Some(rl) = guard.as_ref()
                        {
                            unsafe { CFRunLoopStop(rl.0) };
                        }
                        self.status = MacosKeyGrabStatus::TapUnavailable;
                        warn!(
                            "macOS CGEventTap unavailable or slow to initialize; falling back to SDL3 keyboard grab"
                        );
                    }
                }
                Err(e) => {
                    warn!(error = %e, "Failed to spawn macOS CGEventTap thread");
                    self.status = MacosKeyGrabStatus::TapUnavailable;
                }
            }
        }
    }

    impl Drop for MacosKeyGrabber {
        fn drop(&mut self) {
            self.active.store(false, Ordering::Release);
            self.stop_requested.store(true, Ordering::Release);
            if let Ok(guard) = self.runloop.lock()
                && let Some(rl) = guard.as_ref()
            {
                unsafe { CFRunLoopStop(rl.0) };
            }
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub use macos_impl::MacosKeyGrabber;

#[cfg(not(target_os = "macos"))]
pub struct MacosKeyGrabber {
    _rx: Receiver<CapturedMacEvent>,
    _tx: Sender<CapturedMacEvent>,
}

#[cfg(not(target_os = "macos"))]
impl MacosKeyGrabber {
    pub fn new(_hotkeys: HotkeyMatcher) -> Self {
        let (_tx, _rx) = crossbeam_channel::bounded(1);
        Self { _rx, _tx }
    }

    pub fn status(&self) -> MacosKeyGrabStatus {
        MacosKeyGrabStatus::NotApplicable
    }

    pub fn is_capturing(&self) -> bool {
        false
    }

    pub fn set_active(&mut self, _want_active: bool) {}

    pub fn refresh_now(&mut self) {}

    pub fn try_drain(&self) -> impl Iterator<Item = CapturedMacEvent> + '_ {
        self._rx.try_iter()
    }
}

#[cfg(test)]
mod tests {
    use prismlink_client_core::ClientHotkeySettings;

    use super::*;

    #[test]
    fn macos_cg_event_tap_selectively_captures_system_chords_and_leaves_normal_keys_to_sdl() {
        let matcher = HotkeyMatcher::new(ClientHotkeySettings::default());

        // 1. Modifier transitions (`FlagsChanged`) are NEVER swallowed so WindowServer & SDL3
        //    keep 100% synchronized modifier state and forward LGUI/LCTRL natively.
        let (swallow, next, evs) = classify_macos_cg_event_selective(
            RawMacKeyKind::FlagsChanged,
            0x37,
            CG_FLAG_COMMAND | NX_DEVICE_LCMD,
            SwallowedKeyMode::None,
            &matcher,
        );
        assert!(!swallow);
        assert_eq!(next, None);
        assert!(evs.is_empty());

        // 2. Ordinary typing ('A' = 0x00, Enter = 0x24, plain Space = 0x31) is NEVER swallowed,
        //    guaranteeing native SDL3 delivery without any risk of keyboard blackout.
        for cg_code in [0x00u16, 0x24, 0x31] {
            let (swallow, next, evs) = classify_macos_cg_event_selective(
                RawMacKeyKind::KeyDown { repeat: false },
                cg_code,
                0,
                SwallowedKeyMode::None,
                &matcher,
            );
            assert!(
                !swallow,
                "ordinary key 0x{cg_code:02x} must not be swallowed"
            );
            assert_eq!(next, None);
            assert!(evs.is_empty());
        }

        // 3. Pressing Space (0x31) while Command is held (Win+Space / Cmd+Space) ->
        //    selectively swallowed from macOS Spotlight / Input Source and forwarded as HID Space (0x2C)!
        let (swallow, next, evs) = classify_macos_cg_event_selective(
            RawMacKeyKind::KeyDown { repeat: false },
            0x31,
            CG_FLAG_COMMAND | NX_DEVICE_LCMD,
            SwallowedKeyMode::None,
            &matcher,
        );
        assert!(swallow);
        assert_eq!(next, Some(SwallowedKeyMode::ForwardedSystemKey));
        assert_eq!(
            evs,
            vec![CapturedMacEvent::Key {
                hid_usage: 0x2C,
                pressed: true
            }]
        );

        // 4. Releasing Space (0x31) AFTER Command was already released (flags == 0) still
        //    swallows the matching KeyUp and emits HID 0x2C release cleanly!
        let (swallow, next, evs) = classify_macos_cg_event_selective(
            RawMacKeyKind::KeyUp,
            0x31,
            0,
            SwallowedKeyMode::ForwardedSystemKey,
            &matcher,
        );
        assert!(swallow);
        assert_eq!(next, Some(SwallowedKeyMode::None));
        assert_eq!(
            evs,
            vec![CapturedMacEvent::Key {
                hid_usage: 0x2C,
                pressed: false
            }]
        );

        // 5. Pressing Ctrl+Alt+Shift+P (0x23) -> matched as local ToggleHud escape hotkey,
        //    swallowing Down, Repeat, and Up without leaking to the remote host!
        let (swallow, next, evs) = classify_macos_cg_event_selective(
            RawMacKeyKind::KeyDown { repeat: false },
            0x23,
            CG_FLAG_CONTROL | CG_FLAG_ALTERNATE | CG_FLAG_SHIFT,
            SwallowedKeyMode::None,
            &matcher,
        );
        assert!(swallow);
        assert_eq!(next, Some(SwallowedKeyMode::LocalEscapeHotkey));
        assert_eq!(evs, vec![CapturedMacEvent::Hotkey(HotkeyAction::ToggleHud)]);

        let (swallow, next, evs) = classify_macos_cg_event_selective(
            RawMacKeyKind::KeyUp,
            0x23,
            0,
            SwallowedKeyMode::LocalEscapeHotkey,
            &matcher,
        );
        assert!(swallow);
        assert_eq!(next, Some(SwallowedKeyMode::None));
        assert!(evs.is_empty());
    }

    #[test]
    fn resolve_modifier_uses_per_pair_device_bits_and_ignores_unrelated_flags() {
        // `NX_NONCOALESCEDMASK = 0x0100` appears in real macOS Quartz events even without any
        // device-dependent modifier bit. It must fall back to the generic `CG_FLAG_COMMAND` bit.
        const NX_NONCOALESCEDMASK: u64 = 0x0100;
        assert_eq!(
            resolve_modifier_pressed(0x37, CG_FLAG_COMMAND | NX_NONCOALESCEDMASK),
            Some(true)
        );
        assert_eq!(
            resolve_modifier_pressed(0x37, NX_NONCOALESCEDMASK),
            Some(false)
        );
        // An unrelated modifier's device bit (e.g. LSHIFT) must NOT make LCMD appear released
        // when generic CG_FLAG_COMMAND is set without LCMD/RCMD device bits.
        assert_eq!(
            resolve_modifier_pressed(0x37, CG_FLAG_COMMAND | NX_DEVICE_LSHIFT),
            Some(true)
        );
        // When the same pair's device bit IS present (RCMD), LCMD correctly resolves to released.
        assert_eq!(
            resolve_modifier_pressed(0x37, CG_FLAG_COMMAND | NX_DEVICE_RCMD | NX_NONCOALESCEDMASK),
            Some(false)
        );
    }

    #[test]
    fn system_shortcuts_and_hotkey_repeat_are_handled_correctly() {
        let matcher = HotkeyMatcher::new(prismlink_client_core::ClientHotkeySettings::default());

        assert!(is_macos_system_shortcut(0x31, CG_FLAG_COMMAND)); // Cmd+Space
        assert!(is_macos_system_shortcut(0x31, CG_FLAG_CONTROL)); // Ctrl+Space
        assert!(is_macos_system_shortcut(0x30, CG_FLAG_COMMAND)); // Cmd+Tab
        assert!(is_macos_system_shortcut(0x0C, CG_FLAG_COMMAND)); // Cmd+Q
        assert!(is_macos_system_shortcut(0x7E, CG_FLAG_CONTROL)); // Ctrl+Up
        assert!(!is_macos_system_shortcut(0x08, CG_FLAG_COMMAND)); // Cmd+C stays native SDL
        assert!(!is_macos_system_shortcut(0x00, 0)); // Plain A stays native SDL

        // Auto-repeat on a matched local escape hotkey must be swallowed without leaking KeyDown.
        let (swallow, next, evs) = classify_macos_cg_event_selective(
            RawMacKeyKind::KeyDown { repeat: true },
            0x23,
            CG_FLAG_CONTROL | CG_FLAG_ALTERNATE | CG_FLAG_SHIFT,
            SwallowedKeyMode::LocalEscapeHotkey,
            &matcher,
        );
        assert!(swallow);
        assert_eq!(next, Some(SwallowedKeyMode::LocalEscapeHotkey));
        assert!(evs.is_empty());
    }

    #[test]
    fn tcc_marker_auto_resets_once_when_binary_changes_after_grant() {
        // 1. Fresh install, untrusted -> no reset needed
        let (reset, m1) = evaluate_tcc_marker(None, "0.1.2:100:1000", false);
        assert!(!reset);
        assert!(!m1.was_granted);

        // 2. User grants Accessibility -> records fingerprint + was_granted = true
        let (reset, m2) = evaluate_tcc_marker(Some(&m1), "0.1.2:100:1000", true);
        assert!(!reset);
        assert!(m2.was_granted);
        assert_eq!(m2.exe_fingerprint, "0.1.2:100:1000");

        // 3. Same binary remains trusted across relaunches -> no reset
        let (reset, m3) = evaluate_tcc_marker(Some(&m2), "0.1.2:100:1000", true);
        assert!(!reset);
        assert!(m3.was_granted);

        // 4. User upgrades/reinstalls binary and macOS drops trust -> auto-reset ONCE
        let (reset, m4) = evaluate_tcc_marker(Some(&m3), "0.1.2:200:2000", false);
        assert!(reset);
        assert!(!m4.was_granted);
        assert_eq!(m4.exe_fingerprint, "0.1.2:200:2000");

        // 5. Subsequent check on the same upgraded binary does NOT loop auto-reset
        let (reset, m5) = evaluate_tcc_marker(Some(&m4), "0.1.2:200:2000", false);
        assert!(!reset);
        assert!(!m5.was_granted);

        // 6. Same binary manually revoked by user -> does NOT force-reset
        let (reset, _) = evaluate_tcc_marker(Some(&m3), "0.1.2:100:1000", false);
        assert!(!reset);
    }

    #[test]
    fn compute_exe_fingerprint_reads_existing_file() {
        let exe = std::env::current_exe().expect("current_exe");
        let fp = compute_exe_fingerprint_for_path(&exe).expect("fingerprint");
        assert!(fp.starts_with(env!("CARGO_PKG_VERSION")));
    }
}
