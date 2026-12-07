//! macOS global system shortcut grabber built on Quartz `CGEventTapCreate`.
//!
//! On macOS, `SDL_SetWindowKeyboardGrab` cannot intercept WindowServer-reserved chords such as
//! `Cmd+Space` (Spotlight / Input Source), `Ctrl+Space`, `Cmd+Tab`, `Cmd+H`, `Cmd+Q`, or Mission
//! Control in either Borderless Fullscreen or Exclusive Fullscreen. Installing a session-level
//! `CGEventTap` (`kCGSessionEventTap`, `kCGHeadInsertEventTap`) intercepts those keys BEFORE macOS
//! acts on them, forwards their exact USB HID usage IDs to the remote Host, and exempts
//! PrismLink's own local control hotkeys so the user can never be trapped.

#[cfg(not(target_os = "macos"))]
use crossbeam_channel::{Receiver, Sender};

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
/// or released (`false`) using device-dependent left/right modifier bits with generic fallback.
pub fn resolve_modifier_pressed(cg_keycode: u16, flags: u64) -> Option<bool> {
    // Only test genuine device-dependent left/right modifier bits; exclude non-modifier flags
    // in the low 16 bits such as `NX_NONCOALESCEDMASK` (0x0100) so synthetic/accessibility events
    // with 0x0100 set do not falsely look like released left/right keys.
    const NX_DEVICE_MOD_MASK: u64 = NX_DEVICE_LCTL
        | NX_DEVICE_LSHIFT
        | NX_DEVICE_RSHIFT
        | NX_DEVICE_LCMD
        | NX_DEVICE_RCMD
        | NX_DEVICE_LALT
        | NX_DEVICE_RALT
        | NX_DEVICE_RCTL;
    let has_device_bits = (flags & NX_DEVICE_MOD_MASK) != 0;
    let pressed = match cg_keycode {
        0x3B => {
            if has_device_bits {
                (flags & NX_DEVICE_LCTL) != 0
            } else {
                (flags & CG_FLAG_CONTROL) != 0
            }
        }
        0x3E => {
            if has_device_bits {
                (flags & NX_DEVICE_RCTL) != 0
            } else {
                (flags & CG_FLAG_CONTROL) != 0
            }
        }
        0x38 => {
            if has_device_bits {
                (flags & NX_DEVICE_LSHIFT) != 0
            } else {
                (flags & CG_FLAG_SHIFT) != 0
            }
        }
        0x3C => {
            if has_device_bits {
                (flags & NX_DEVICE_RSHIFT) != 0
            } else {
                (flags & CG_FLAG_SHIFT) != 0
            }
        }
        0x3A => {
            if has_device_bits {
                (flags & NX_DEVICE_LALT) != 0
            } else {
                (flags & CG_FLAG_ALTERNATE) != 0
            }
        }
        0x3D => {
            if has_device_bits {
                (flags & NX_DEVICE_RALT) != 0
            } else {
                (flags & CG_FLAG_ALTERNATE) != 0
            }
        }
        0x37 => {
            if has_device_bits {
                (flags & NX_DEVICE_LCMD) != 0
            } else {
                (flags & CG_FLAG_COMMAND) != 0
            }
        }
        0x36 => {
            if has_device_bits {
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

/// Pure, unit-testable classifier invoked from the macOS `CGEventTap` callback whenever keyboard
/// grab is active. Returns `(swallow_from_macos, emitted_events)`.
pub fn classify_macos_cg_event(
    kind: RawMacKeyKind,
    cg_keycode: u16,
    flags: u64,
    hotkeys: &HotkeyMatcher,
) -> (bool, Vec<CapturedMacEvent>) {
    let Some(hid) = cg_keycode_to_hid_usage(cg_keycode) else {
        // Unknown hardware/media key (e.g. brightness/volume): leave untouched for macOS.
        return (false, Vec::new());
    };

    let ctrl = (flags & CG_FLAG_CONTROL) != 0;
    let alt = (flags & CG_FLAG_ALTERNATE) != 0;
    let shift = (flags & CG_FLAG_SHIFT) != 0;
    let super_key = (flags & CG_FLAG_COMMAND) != 0;

    match kind {
        RawMacKeyKind::KeyDown { repeat } => {
            let mut out = Vec::new();
            if hotkeys.is_ptt_hid(hid) {
                out.push(CapturedMacEvent::Ptt(true));
            }
            if let Some(action) = hotkeys.match_action_hid(hid, ctrl, alt, shift, super_key) {
                if !repeat {
                    out.push(CapturedMacEvent::Hotkey(action));
                }
                return (true, out);
            }
            out.push(CapturedMacEvent::Key {
                hid_usage: hid,
                pressed: true,
            });
            (true, out)
        }
        RawMacKeyKind::KeyUp => {
            let mut out = Vec::new();
            if hotkeys.is_ptt_hid(hid) {
                out.push(CapturedMacEvent::Ptt(false));
            }
            out.push(CapturedMacEvent::Key {
                hid_usage: hid,
                pressed: false,
            });
            (true, out)
        }
        RawMacKeyKind::FlagsChanged => {
            if hid == 0x39 {
                // macOS delivers CapsLock transitions as a single latched `FlagsChanged` edge.
                // Emit a complete press+release tap so remote Hosts toggle CapsLock cleanly
                // without leaving key 0x39 logically held down forever.
                return (
                    true,
                    vec![
                        CapturedMacEvent::Key {
                            hid_usage: 0x39,
                            pressed: true,
                        },
                        CapturedMacEvent::Key {
                            hid_usage: 0x39,
                            pressed: false,
                        },
                    ],
                );
            }
            let Some(pressed) = resolve_modifier_pressed(cg_keycode, flags) else {
                return (false, Vec::new());
            };
            let mut out = Vec::new();
            if hotkeys.is_ptt_hid(hid) {
                out.push(CapturedMacEvent::Ptt(pressed));
            }
            out.push(CapturedMacEvent::Key {
                hid_usage: hid,
                pressed,
            });
            (true, out)
        }
    }
}

/// Check macOS Accessibility permission without triggering a system dialog.
pub fn is_macos_accessibility_trusted() -> bool {
    #[cfg(target_os = "macos")]
    {
        unsafe { macos_impl::AXIsProcessTrusted() != 0 }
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
    use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    use crossbeam_channel::{Receiver, Sender};
    use tracing::{info, warn};

    use super::{CapturedMacEvent, MacosKeyGrabStatus, RawMacKeyKind, classify_macos_cg_event};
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

    pub fn prompt_accessibility_permission() -> bool {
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
        if !trusted {
            let _ = Command::new("/usr/bin/open")
                .arg(
                    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
                )
                .spawn();
        }
        trusted
    }

    pub fn reset_and_prompt_accessibility_permission() -> bool {
        let _ = Command::new("/usr/bin/tccutil")
            .args(["reset", "Accessibility", "com.crackrammer.prismlink"])
            .status();
        prompt_accessibility_permission()
    }

    struct TapContext {
        active: Arc<AtomicBool>,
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
        let flags = unsafe { CGEventGetFlags(event) };

        let (swallow, events) =
            classify_macos_cg_event(kind, raw_keycode as u16, flags, &ctx.hotkeys);
        for ev in events {
            let _ = ctx.tx.try_send(ev);
        }
        if swallow { std::ptr::null_mut() } else { event }
    }

    struct SendRunLoop(CFRunLoopRef);
    unsafe impl Send for SendRunLoop {}

    pub struct MacosKeyGrabber {
        active: Arc<AtomicBool>,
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
            self.active.store(
                want_active && self.status == MacosKeyGrabStatus::Active,
                Ordering::Release,
            );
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
            if unsafe { AXIsProcessTrusted() } == 0 {
                self.status = MacosKeyGrabStatus::NeedsAccessibilityPermission;
                return;
            }

            self.stop_requested.store(false, Ordering::Release);
            let active = Arc::clone(&self.active);
            let stop_requested = Arc::clone(&self.stop_requested);
            let runloop_slot = Arc::clone(&self.runloop);
            let tx = self.tx.clone();
            let hotkeys = self.hotkeys.clone();
            let (ready_tx, ready_rx) = crossbeam_channel::bounded::<bool>(1);

            match std::thread::Builder::new()
                .name("prismlink-macos-keytap".into())
                .spawn(move || {
                    let ctx = Box::new(TapContext {
                        active,
                        tap_port: AtomicPtr::new(std::ptr::null_mut()),
                        tx,
                        hotkeys,
                    });
                    let ctx_ptr = Box::into_raw(ctx);
                    let mask: CGEventMask = (1u64 << K_CG_EVENT_KEY_DOWN)
                        | (1u64 << K_CG_EVENT_KEY_UP)
                        | (1u64 << K_CG_EVENT_FLAGS_CHANGED);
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
                        .recv_timeout(Duration::from_secs(2))
                        .unwrap_or(false)
                    {
                        self.thread = Some(handle);
                        self.status = MacosKeyGrabStatus::Active;
                        info!(
                            "macOS Quartz CGEventTap installed for global system shortcut capture"
                        );
                    } else {
                        self.stop_requested.store(true, Ordering::Release);
                        if let Ok(guard) = self.runloop.lock()
                            && let Some(rl) = guard.as_ref()
                        {
                            unsafe { CFRunLoopStop(rl.0) };
                        }
                        let _ = handle.join();
                        self.status = MacosKeyGrabStatus::TapUnavailable;
                        warn!(
                            "macOS CGEventTapCreate returned NULL; falling back to SDL3 keyboard grab"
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
    fn macos_cg_event_tap_captures_cmd_space_and_exempts_local_escape_hotkeys() {
        let matcher = HotkeyMatcher::new(ClientHotkeySettings::default());

        // 1. Pressing Left Command (0x37) -> HID 0xE3 pressed & swallowed
        let (swallow, evs) = classify_macos_cg_event(
            RawMacKeyKind::FlagsChanged,
            0x37,
            CG_FLAG_COMMAND | NX_DEVICE_LCMD,
            &matcher,
        );
        assert!(swallow);
        assert_eq!(
            evs,
            vec![CapturedMacEvent::Key {
                hid_usage: 0xE3,
                pressed: true
            }]
        );

        // 2. Pressing Space (0x31) while Command is held (Win+Space / Cmd+Space) ->
        //    swallowed from macOS Spotlight / Input Source and forwarded as HID Space (0x2C)!
        let (swallow, evs) = classify_macos_cg_event(
            RawMacKeyKind::KeyDown { repeat: false },
            0x31,
            CG_FLAG_COMMAND | NX_DEVICE_LCMD,
            &matcher,
        );
        assert!(swallow);
        assert_eq!(
            evs,
            vec![CapturedMacEvent::Key {
                hid_usage: 0x2C,
                pressed: true
            }]
        );

        // 3. Pressing Ctrl+Alt+Shift+P (0x23) -> matched as local ToggleHud escape hotkey,
        //    never leaks to remote host or traps the user!
        let (swallow, evs) = classify_macos_cg_event(
            RawMacKeyKind::KeyDown { repeat: false },
            0x23,
            CG_FLAG_CONTROL | CG_FLAG_ALTERNATE | CG_FLAG_SHIFT,
            &matcher,
        );
        assert!(swallow);
        assert_eq!(evs, vec![CapturedMacEvent::Hotkey(HotkeyAction::ToggleHud)]);

        // 4. Releasing Left Command (0x37) -> HID 0xE3 released
        let (swallow, evs) =
            classify_macos_cg_event(RawMacKeyKind::FlagsChanged, 0x37, 0, &matcher);
        assert!(swallow);
        assert_eq!(
            evs,
            vec![CapturedMacEvent::Key {
                hid_usage: 0xE3,
                pressed: false
            }]
        );

        // 5. Right Option (0x3D) triggers PTT state + HID 0xE6
        let (swallow, evs) = classify_macos_cg_event(
            RawMacKeyKind::FlagsChanged,
            0x3D,
            CG_FLAG_ALTERNATE | NX_DEVICE_RALT,
            &matcher,
        );
        assert!(swallow);
        assert_eq!(
            evs,
            vec![
                CapturedMacEvent::Ptt(true),
                CapturedMacEvent::Key {
                    hid_usage: 0xE6,
                    pressed: true
                }
            ]
        );
    }

    #[test]
    fn resolve_modifier_ignores_non_coalesced_low_flag() {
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
        // When a genuine device bit IS present (e.g. RCMD), LCMD correctly resolves to released.
        assert_eq!(
            resolve_modifier_pressed(0x37, CG_FLAG_COMMAND | NX_DEVICE_RCMD | NX_NONCOALESCEDMASK),
            Some(false)
        );
    }

    #[test]
    fn capslock_flags_changed_emits_tap_and_hotkey_repeat_is_swallowed() {
        let matcher = HotkeyMatcher::new(prismlink_client_core::ClientHotkeySettings::default());

        // CapsLock FlagsChanged must emit a complete press+release tap instead of leaving 0x39 stuck.
        let (swallow, evs) = classify_macos_cg_event(
            RawMacKeyKind::FlagsChanged,
            0x39,
            CG_FLAG_ALPHA_SHIFT,
            &matcher,
        );
        assert!(swallow);
        assert_eq!(
            evs,
            vec![
                CapturedMacEvent::Key {
                    hid_usage: 0x39,
                    pressed: true
                },
                CapturedMacEvent::Key {
                    hid_usage: 0x39,
                    pressed: false
                }
            ]
        );

        // Auto-repeat on a matched local escape hotkey must be swallowed without leaking KeyDown.
        let (swallow, evs) = classify_macos_cg_event(
            RawMacKeyKind::KeyDown { repeat: true },
            0x23,
            CG_FLAG_CONTROL | CG_FLAG_ALTERNATE | CG_FLAG_SHIFT,
            &matcher,
        );
        assert!(swallow);
        assert!(evs.is_empty());
    }
}
