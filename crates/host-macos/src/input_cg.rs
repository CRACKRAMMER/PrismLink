use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use core_graphics::display::CGDisplay;
use core_graphics::event::{
    CGEvent, CGEventFlags, CGEventTapLocation, CGEventType, CGMouseButton, EventField,
    ScrollEventUnit,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::{CGPoint, CGRect};
use prismlink_host_core::{CursorCaptureSnapshot, HostError, InputInjector};
use prismlink_media_common::MouseButton;

use crate::keymap::hid_usage_to_macos_vk;

const BTN_LEFT_MASK: u8 = 1 << 0;
const BTN_RIGHT_MASK: u8 = 1 << 1;
const BTN_MIDDLE_MASK: u8 = 1 << 2;
const BTN_SIDE_BACK_MASK: u8 = 1 << 3;
const BTN_SIDE_FWD_MASK: u8 = 1 << 4;
const DOUBLE_CLICK_MAX_GAP: Duration = Duration::from_millis(500);
const DOUBLE_CLICK_MAX_DIST_SQ: f64 = 25.0; // 5pt radius
const SCROLL_PX_PER_DETENT: f32 = 45.0;
const BOUNDS_CACHE_TTL: Duration = Duration::from_secs(1);

const MOD_LCTRL: u8 = 1 << 0;
const MOD_LSHIFT: u8 = 1 << 1;
const MOD_LALT: u8 = 1 << 2;
const MOD_LGUI: u8 = 1 << 3;
const MOD_RCTRL: u8 = 1 << 4;
const MOD_RSHIFT: u8 = 1 << 5;
const MOD_RALT: u8 = 1 << 6;
const MOD_RGUI: u8 = 1 << 7;

// Device-dependent left/right modifier bits in the lower 16 bits of `CGEventFlags` (IOLLEvent.h).
const NX_DEVICE_LCTL: u64 = 0x0000_0001;
const NX_DEVICE_LSHIFT: u64 = 0x0000_0002;
const NX_DEVICE_RSHIFT: u64 = 0x0000_0004;
const NX_DEVICE_LCMD: u64 = 0x0000_0008;
const NX_DEVICE_RCMD: u64 = 0x0000_0010;
const NX_DEVICE_LALT: u64 = 0x0000_0020;
const NX_DEVICE_RALT: u64 = 0x0000_0040;
const NX_DEVICE_RCTL: u64 = 0x0000_2000;

#[derive(Debug, Default)]
struct MacInputState {
    pressed_buttons: u8,
    held_mods: u8,
    pressed_keys: HashSet<u16>,
    caps_lock: bool,
    cursor_pos: Option<CGPoint>,
    cached_bounds: Option<((f64, f64, f64, f64), Instant)>,
    cached_display_rects: HashMap<u32, (CGRect, Instant)>,
    last_click_btn: Option<MouseButton>,
    last_click_at: Option<Instant>,
    last_click_pos: Option<CGPoint>,
    click_count: i64,
    scroll_px_acc_x: f32,
    scroll_px_acc_y: f32,
}

impl MacInputState {
    fn cg_modifier_flags(&self) -> CGEventFlags {
        let mut raw = 0u64;
        if (self.held_mods & MOD_LSHIFT) != 0 {
            raw |= CGEventFlags::CGEventFlagShift.bits() | NX_DEVICE_LSHIFT;
        }
        if (self.held_mods & MOD_RSHIFT) != 0 {
            raw |= CGEventFlags::CGEventFlagShift.bits() | NX_DEVICE_RSHIFT;
        }
        if (self.held_mods & MOD_LCTRL) != 0 {
            raw |= CGEventFlags::CGEventFlagControl.bits() | NX_DEVICE_LCTL;
        }
        if (self.held_mods & MOD_RCTRL) != 0 {
            raw |= CGEventFlags::CGEventFlagControl.bits() | NX_DEVICE_RCTL;
        }
        if (self.held_mods & MOD_LALT) != 0 {
            raw |= CGEventFlags::CGEventFlagAlternate.bits() | NX_DEVICE_LALT;
        }
        if (self.held_mods & MOD_RALT) != 0 {
            raw |= CGEventFlags::CGEventFlagAlternate.bits() | NX_DEVICE_RALT;
        }
        if (self.held_mods & MOD_LGUI) != 0 {
            raw |= CGEventFlags::CGEventFlagCommand.bits() | NX_DEVICE_LCMD;
        }
        if (self.held_mods & MOD_RGUI) != 0 {
            raw |= CGEventFlags::CGEventFlagCommand.bits() | NX_DEVICE_RCMD;
        }
        if self.caps_lock {
            raw |= CGEventFlags::CGEventFlagAlphaShift.bits();
        }
        CGEventFlags::from_bits_retain(raw)
    }
}

fn modifier_bit_for_hid(hid_usage: u16) -> Option<u8> {
    match hid_usage {
        0xE0 => Some(MOD_LCTRL),
        0xE1 => Some(MOD_LSHIFT),
        0xE2 => Some(MOD_LALT),
        0xE3 => Some(MOD_LGUI),
        0xE4 => Some(MOD_RCTRL),
        0xE5 => Some(MOD_RSHIFT),
        0xE6 => Some(MOD_RALT),
        0xE7 => Some(MOD_RGUI),
        _ => None,
    }
}

/// macOS `CGEventPost` input injector supporting true relative mouse deltas
/// (`kCGMouseEventDeltaX` / `kCGMouseEventDeltaY`), drag events while buttons are held,
/// multi-click `MOUSE_EVENT_CLICK_STATE` tracking, high-resolution scroll scaling,
/// USB HID -> macOS Virtual KeyCodes, and Unicode ASR text injection.
#[derive(Debug, Default)]
pub struct MacOsInputInjector {
    state: Mutex<MacInputState>,
}

impl MacOsInputInjector {
    fn source() -> Result<CGEventSource, HostError> {
        // Reuse one thread-local `CGEventSource` instead of allocating a fresh HID source
        // via WindowServer Mach IPC on every 1 kHz mouse event.
        thread_local! {
            static CACHED_SOURCE: std::cell::RefCell<Option<CGEventSource>> =
                const { std::cell::RefCell::new(None) };
        }
        CACHED_SOURCE.with(|slot| {
            let mut borrow = slot.borrow_mut();
            if let Some(ref src) = *borrow {
                return Ok(src.clone());
            }
            let created = CGEventSource::new(CGEventSourceStateID::HIDSystemState)
                .map_err(|_| HostError::Input("CGEventSource::new failed".into()))?;
            *borrow = Some(created.clone());
            Ok(created)
        })
    }

    fn cached_display_bounds(st: &mut MacInputState, display_id: u32) -> CGRect {
        let now = Instant::now();
        if let Some(&(rect, at)) = st.cached_display_rects.get(&display_id)
            && now.saturating_duration_since(at) < BOUNDS_CACHE_TTL
        {
            return rect;
        }
        let disp = CGDisplay::new(crate::pipeline_sck_vt::resolve_macos_cg_display_id(
            display_id,
        ));
        let bounds = disp.bounds();
        st.cached_display_rects.insert(display_id, (bounds, now));
        bounds
    }

    fn current_cursor_pos() -> CGPoint {
        CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
            .ok()
            .and_then(|src| CGEvent::new(src).ok())
            .map(|ev| ev.location())
            .unwrap_or_else(|| CGPoint::new(0.0, 0.0))
    }

    fn query_virtual_desktop_bounds() -> Option<(f64, f64, f64, f64)> {
        let displays = CGDisplay::active_displays().unwrap_or_else(|_| vec![CGDisplay::main().id]);
        if displays.is_empty() {
            return None;
        }
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for id in displays {
            let b = CGDisplay::new(id).bounds();
            min_x = min_x.min(b.origin.x);
            min_y = min_y.min(b.origin.y);
            max_x = max_x.max(b.origin.x + (b.size.width - 1.0).max(0.0));
            max_y = max_y.max(b.origin.y + (b.size.height - 1.0).max(0.0));
        }
        if !min_x.is_finite() || !max_x.is_finite() {
            return None;
        }
        Some((min_x, min_y, max_x, max_y))
    }

    fn clamp_to_virtual_desktop(st: &mut MacInputState, pt: CGPoint) -> CGPoint {
        let now = Instant::now();
        let bounds = match st.cached_bounds {
            Some((b, at)) if now.saturating_duration_since(at) < BOUNDS_CACHE_TTL => Some(b),
            _ => {
                let fresh = Self::query_virtual_desktop_bounds();
                if let Some(b) = fresh {
                    st.cached_bounds = Some((b, now));
                }
                fresh
            }
        };
        let Some((min_x, min_y, max_x, max_y)) = bounds else {
            return pt;
        };
        CGPoint::new(pt.x.clamp(min_x, max_x), pt.y.clamp(min_y, max_y))
    }

    fn move_event_type_for_buttons(mask: u8) -> (CGEventType, CGMouseButton, Option<i64>) {
        if (mask & BTN_LEFT_MASK) != 0 {
            (CGEventType::LeftMouseDragged, CGMouseButton::Left, None)
        } else if (mask & BTN_RIGHT_MASK) != 0 {
            (CGEventType::RightMouseDragged, CGMouseButton::Right, None)
        } else if (mask & BTN_MIDDLE_MASK) != 0 {
            (
                CGEventType::OtherMouseDragged,
                CGMouseButton::Center,
                Some(2),
            )
        } else if (mask & BTN_SIDE_BACK_MASK) != 0 {
            (
                CGEventType::OtherMouseDragged,
                CGMouseButton::Center,
                Some(3),
            )
        } else if (mask & BTN_SIDE_FWD_MASK) != 0 {
            (
                CGEventType::OtherMouseDragged,
                CGMouseButton::Center,
                Some(4),
            )
        } else {
            (CGEventType::MouseMoved, CGMouseButton::Left, None)
        }
    }
}

impl InputInjector for MacOsInputInjector {
    fn move_mouse_relative(&self, dx: f32, dy: f32) -> Result<(), HostError> {
        if !dx.is_finite() || !dy.is_finite() {
            return Ok(());
        }
        let src = Self::source()?;
        let (next, ev_type, cg_btn, other_num, flags) = {
            let mut st = self.state.lock().unwrap();
            let cur = st.cursor_pos.unwrap_or_else(Self::current_cursor_pos);
            let next = Self::clamp_to_virtual_desktop(
                &mut st,
                CGPoint::new(cur.x + f64::from(dx), cur.y + f64::from(dy)),
            );
            st.cursor_pos = Some(next);
            let (ev_type, cg_btn, other_num) =
                Self::move_event_type_for_buttons(st.pressed_buttons);
            (next, ev_type, cg_btn, other_num, st.cg_modifier_flags())
        };
        let ev = CGEvent::new_mouse_event(src, ev_type, next, cg_btn)
            .map_err(|_| HostError::Input("CGEvent::new_mouse_event failed".into()))?;
        ev.set_integer_value_field(EventField::MOUSE_EVENT_DELTA_X, dx.round() as i64);
        ev.set_integer_value_field(EventField::MOUSE_EVENT_DELTA_Y, dy.round() as i64);
        if let Some(btn_num) = other_num {
            ev.set_integer_value_field(EventField::MOUSE_EVENT_BUTTON_NUMBER, btn_num);
        }
        ev.set_flags(flags);
        ev.post(CGEventTapLocation::HID);
        Ok(())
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
        let src = Self::source()?;
        let (pt, ev_type, cg_btn, other_num, flags) = {
            let mut st = self.state.lock().unwrap();
            let bounds = Self::cached_display_bounds(&mut st, display_id);
            let max_dx = (bounds.size.width - 1.0).max(0.0);
            let max_dy = (bounds.size.height - 1.0).max(0.0);
            let pt = CGPoint::new(
                bounds.origin.x + max_dx * f64::from(norm_x.clamp(0.0, 1.0)),
                bounds.origin.y + max_dy * f64::from(norm_y.clamp(0.0, 1.0)),
            );
            st.cursor_pos = Some(pt);
            let (ev_type, cg_btn, other_num) =
                Self::move_event_type_for_buttons(st.pressed_buttons);
            (pt, ev_type, cg_btn, other_num, st.cg_modifier_flags())
        };
        let ev = CGEvent::new_mouse_event(src, ev_type, pt, cg_btn)
            .map_err(|_| HostError::Input("CGEvent::new_mouse_event failed".into()))?;
        if let Some(btn_num) = other_num {
            ev.set_integer_value_field(EventField::MOUSE_EVENT_BUTTON_NUMBER, btn_num);
        }
        ev.set_flags(flags);
        ev.post(CGEventTapLocation::HID);
        Ok(())
    }

    fn mouse_button(&self, button: MouseButton, pressed: bool) -> Result<(), HostError> {
        let src = Self::source()?;
        let (pos, click_state, flags) = {
            let mut st = self.state.lock().unwrap();
            let pos = st.cursor_pos.unwrap_or_else(Self::current_cursor_pos);
            let bit = match button {
                MouseButton::Left => BTN_LEFT_MASK,
                MouseButton::Right => BTN_RIGHT_MASK,
                MouseButton::Middle => BTN_MIDDLE_MASK,
                MouseButton::SideBack => BTN_SIDE_BACK_MASK,
                MouseButton::SideForward => BTN_SIDE_FWD_MASK,
            };
            if pressed {
                st.pressed_buttons |= bit;
                let now = Instant::now();
                let same_streak = st.last_click_btn == Some(button)
                    && st
                        .last_click_at
                        .is_some_and(|t| now.saturating_duration_since(t) <= DOUBLE_CLICK_MAX_GAP)
                    && st.last_click_pos.is_some_and(|p| {
                        let dx = p.x - pos.x;
                        let dy = p.y - pos.y;
                        dx * dx + dy * dy <= DOUBLE_CLICK_MAX_DIST_SQ
                    });
                st.click_count = if same_streak {
                    (st.click_count + 1).min(3)
                } else {
                    1
                };
                st.last_click_btn = Some(button);
                st.last_click_at = Some(now);
                st.last_click_pos = Some(pos);
            } else {
                st.pressed_buttons &= !bit;
            }
            (pos, st.click_count.max(1), st.cg_modifier_flags())
        };
        let (ev_type, cg_btn, other_num) = match (button, pressed) {
            (MouseButton::Left, true) => (CGEventType::LeftMouseDown, CGMouseButton::Left, None),
            (MouseButton::Left, false) => (CGEventType::LeftMouseUp, CGMouseButton::Left, None),
            (MouseButton::Right, true) => (CGEventType::RightMouseDown, CGMouseButton::Right, None),
            (MouseButton::Right, false) => (CGEventType::RightMouseUp, CGMouseButton::Right, None),
            (MouseButton::Middle, true) => {
                (CGEventType::OtherMouseDown, CGMouseButton::Center, Some(2))
            }
            (MouseButton::Middle, false) => {
                (CGEventType::OtherMouseUp, CGMouseButton::Center, Some(2))
            }
            (MouseButton::SideBack, true) => {
                (CGEventType::OtherMouseDown, CGMouseButton::Center, Some(3))
            }
            (MouseButton::SideBack, false) => {
                (CGEventType::OtherMouseUp, CGMouseButton::Center, Some(3))
            }
            (MouseButton::SideForward, true) => {
                (CGEventType::OtherMouseDown, CGMouseButton::Center, Some(4))
            }
            (MouseButton::SideForward, false) => {
                (CGEventType::OtherMouseUp, CGMouseButton::Center, Some(4))
            }
        };
        let ev = CGEvent::new_mouse_event(src, ev_type, pos, cg_btn)
            .map_err(|_| HostError::Input("CGEvent::new_mouse_event failed".into()))?;
        ev.set_integer_value_field(EventField::MOUSE_EVENT_CLICK_STATE, click_state);
        if let Some(btn_num) = other_num {
            ev.set_integer_value_field(EventField::MOUSE_EVENT_BUTTON_NUMBER, btn_num);
        }
        ev.set_flags(flags);
        ev.post(CGEventTapLocation::HID);
        Ok(())
    }

    fn mouse_scroll(&self, delta_x: f32, delta_y: f32) -> Result<(), HostError> {
        if !delta_x.is_finite() || !delta_y.is_finite() {
            return Ok(());
        }
        let (px_x, px_y, flags) = {
            let mut st = self.state.lock().unwrap();
            if (delta_x > 0.0 && st.scroll_px_acc_x < 0.0)
                || (delta_x < 0.0 && st.scroll_px_acc_x > 0.0)
            {
                st.scroll_px_acc_x = 0.0;
            }
            if (delta_y > 0.0 && st.scroll_px_acc_y < 0.0)
                || (delta_y < 0.0 && st.scroll_px_acc_y > 0.0)
            {
                st.scroll_px_acc_y = 0.0;
            }
            st.scroll_px_acc_x += delta_x * SCROLL_PX_PER_DETENT;
            st.scroll_px_acc_y += delta_y * SCROLL_PX_PER_DETENT;
            let sx = st.scroll_px_acc_x.trunc() as i32;
            let sy = st.scroll_px_acc_y.trunc() as i32;
            st.scroll_px_acc_x -= sx as f32;
            st.scroll_px_acc_y -= sy as f32;
            (sx, sy, st.cg_modifier_flags())
        };
        if px_x == 0 && px_y == 0 {
            return Ok(());
        }
        let src = Self::source()?;
        // CoreGraphics wheel2 treats positive values as scroll-left (opposite of SDL/Windows/Linux
        // where positive `delta_x` means scroll-right), so negate `px_x` (Audit #13).
        let ev = CGEvent::new_scroll_event(src, ScrollEventUnit::PIXEL, 2, px_y, -px_x, 0)
            .map_err(|_| HostError::Input("CGEvent::new_scroll_event failed".into()))?;
        ev.set_flags(flags);
        ev.post(CGEventTapLocation::HID);
        Ok(())
    }

    fn key_event(&self, hid_usage: u16, pressed: bool) -> Result<(), HostError> {
        let Some(vk) = hid_usage_to_macos_vk(hid_usage) else {
            return Ok(());
        };
        let (is_flags_changed, flags) = {
            let mut st = self.state.lock().unwrap();
            if let Some(bit) = modifier_bit_for_hid(hid_usage) {
                if pressed {
                    st.held_mods |= bit;
                } else {
                    st.held_mods &= !bit;
                }
                (true, st.cg_modifier_flags())
            } else if hid_usage == 0x39 {
                if pressed {
                    st.caps_lock = !st.caps_lock;
                }
                (true, st.cg_modifier_flags())
            } else {
                if pressed {
                    st.pressed_keys.insert(hid_usage);
                } else {
                    st.pressed_keys.remove(&hid_usage);
                }
                (false, st.cg_modifier_flags())
            }
        };
        let src = Self::source()?;
        let ev = CGEvent::new_keyboard_event(src, vk, pressed)
            .map_err(|_| HostError::Input("CGEvent::new_keyboard_event failed".into()))?;
        if is_flags_changed {
            ev.set_type(CGEventType::FlagsChanged);
        }
        ev.set_flags(flags);
        ev.post(CGEventTapLocation::HID);
        Ok(())
    }

    fn release_all_keys(&self) -> Result<(), HostError> {
        let (keys_to_release, mods_to_release) = {
            let mut st = self.state.lock().unwrap();
            let keys: Vec<u16> = st.pressed_keys.drain().collect();
            let held_mods = st.held_mods;
            st.held_mods = 0;
            let mut mods = Vec::new();
            for (hid, bit) in [
                (0xE0u16, MOD_LCTRL),
                (0xE1, MOD_LSHIFT),
                (0xE2, MOD_LALT),
                (0xE3, MOD_LGUI),
                (0xE4, MOD_RCTRL),
                (0xE5, MOD_RSHIFT),
                (0xE6, MOD_RALT),
                (0xE7, MOD_RGUI),
            ] {
                if (held_mods & bit) != 0 {
                    mods.push(hid);
                }
            }
            (keys, mods)
        };
        for hid in keys_to_release {
            if let Some(vk) = hid_usage_to_macos_vk(hid)
                && let Ok(src) = Self::source()
                && let Ok(ev) = CGEvent::new_keyboard_event(src, vk, false)
            {
                ev.set_flags(CGEventFlags::CGEventFlagNull);
                ev.post(CGEventTapLocation::HID);
            }
        }
        for hid in mods_to_release {
            if let Some(vk) = hid_usage_to_macos_vk(hid)
                && let Ok(src) = Self::source()
                && let Ok(ev) = CGEvent::new_keyboard_event(src, vk, false)
            {
                ev.set_type(CGEventType::FlagsChanged);
                ev.set_flags(CGEventFlags::CGEventFlagNull);
                ev.post(CGEventTapLocation::HID);
            }
        }
        Ok(())
    }

    fn release_all_mouse_buttons(&self) -> Result<(), HostError> {
        let mask = self.state.lock().unwrap().pressed_buttons;
        for (bit, btn) in [
            (BTN_LEFT_MASK, MouseButton::Left),
            (BTN_RIGHT_MASK, MouseButton::Right),
            (BTN_MIDDLE_MASK, MouseButton::Middle),
            (BTN_SIDE_BACK_MASK, MouseButton::SideBack),
            (BTN_SIDE_FWD_MASK, MouseButton::SideForward),
        ] {
            if (mask & bit) != 0 {
                let _ = self.mouse_button(btn, false);
            }
        }
        Ok(())
    }

    fn query_cursor_capture_state(&self) -> Option<CursorCaptureSnapshot> {
        type CgCursorIsVisibleFn = unsafe extern "C" fn() -> libc::c_int;
        let sym = unsafe { libc::dlsym(libc::RTLD_DEFAULT, c"CGCursorIsVisible".as_ptr()) };
        if sym.is_null() {
            return None;
        }
        let f: CgCursorIsVisibleFn = unsafe { std::mem::transmute(sym) };
        let visible = unsafe { f() != 0 };
        Some(CursorCaptureSnapshot {
            pointer_locked_or_hidden: !visible,
            cursor_visible: visible,
            cursor_confined: false,
        })
    }

    fn inject_utf8_text(&self, text: &str) -> Result<(), HostError> {
        if text.is_empty() {
            return Ok(());
        }
        // CoreGraphics `CGEventKeyboardSetUnicodeString` truncates beyond 20 UTF-16 code units,
        // and requires paired key-down + key-up events so focused macOS apps never see stuck keys.
        let mut chunk = String::new();
        let mut utf16_len = 0usize;
        for ch in text.chars() {
            let need = ch.len_utf16();
            if utf16_len + need > 16 && !chunk.is_empty() {
                Self::post_unicode_chunk(&chunk)?;
                chunk.clear();
                utf16_len = 0;
            }
            chunk.push(ch);
            utf16_len += need;
        }
        if !chunk.is_empty() {
            Self::post_unicode_chunk(&chunk)?;
        }
        Ok(())
    }
}

impl MacOsInputInjector {
    fn post_unicode_chunk(chunk: &str) -> Result<(), HostError> {
        let src_down = Self::source()?;
        let down = CGEvent::new_keyboard_event(src_down, 0, true)
            .map_err(|_| HostError::Input("CGEvent::new_keyboard_event(down) failed".into()))?;
        down.set_string(chunk);
        down.post(CGEventTapLocation::HID);

        let src_up = Self::source()?;
        let up = CGEvent::new_keyboard_event(src_up, 0, false)
            .map_err(|_| HostError::Input("CGEvent::new_keyboard_event(up) failed".into()))?;
        up.set_string(chunk);
        up.post(CGEventTapLocation::HID);
        Ok(())
    }
}
