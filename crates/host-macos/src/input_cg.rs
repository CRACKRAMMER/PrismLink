use std::sync::Mutex;
use std::time::{Duration, Instant};

use core_graphics::display::CGDisplay;
use core_graphics::event::{
    CGEvent, CGEventTapLocation, CGEventType, CGMouseButton, EventField, ScrollEventUnit,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::CGPoint;
use prismlink_host_core::{HostError, InputInjector};
use prismlink_media_common::MouseButton;

use crate::keymap::hid_usage_to_macos_vk;

const BTN_LEFT_MASK: u8 = 1 << 0;
const BTN_RIGHT_MASK: u8 = 1 << 1;
const BTN_OTHER_MASK: u8 = 1 << 2;
const DOUBLE_CLICK_MAX_GAP: Duration = Duration::from_millis(500);
const DOUBLE_CLICK_MAX_DIST_SQ: f64 = 25.0; // 5pt radius
const SCROLL_PX_PER_DETENT: f32 = 45.0;

#[derive(Debug, Default)]
struct MacInputState {
    pressed_buttons: u8,
    cursor_pos: Option<CGPoint>,
    last_click_btn: Option<MouseButton>,
    last_click_at: Option<Instant>,
    last_click_pos: Option<CGPoint>,
    click_count: i64,
    scroll_px_acc_x: f32,
    scroll_px_acc_y: f32,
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
        CGEventSource::new(CGEventSourceStateID::HIDSystemState)
            .map_err(|_| HostError::Input("CGEventSource::new failed".into()))
    }

    fn current_cursor_pos() -> CGPoint {
        CGEventSource::new(CGEventSourceStateID::CombinedSessionState)
            .ok()
            .and_then(|src| CGEvent::new(src).ok())
            .map(|ev| ev.location())
            .unwrap_or_else(|| CGPoint::new(0.0, 0.0))
    }

    fn clamp_to_virtual_desktop(pt: CGPoint) -> CGPoint {
        let displays = CGDisplay::active_displays().unwrap_or_else(|_| vec![CGDisplay::main().id]);
        if displays.is_empty() {
            return pt;
        }
        let mut min_x = f64::INFINITY;
        let mut min_y = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut max_y = f64::NEG_INFINITY;
        for id in displays {
            let b = CGDisplay::new(id).bounds();
            min_x = min_x.min(b.origin.x);
            min_y = min_y.min(b.origin.y);
            max_x = max_x.max(b.origin.x + b.size.width - 1.0);
            max_y = max_y.max(b.origin.y + b.size.height - 1.0);
        }
        if !min_x.is_finite() || !max_x.is_finite() {
            return pt;
        }
        CGPoint::new(pt.x.clamp(min_x, max_x), pt.y.clamp(min_y, max_y))
    }

    fn move_event_type_for_buttons(mask: u8) -> (CGEventType, CGMouseButton) {
        if (mask & BTN_LEFT_MASK) != 0 {
            (CGEventType::LeftMouseDragged, CGMouseButton::Left)
        } else if (mask & BTN_RIGHT_MASK) != 0 {
            (CGEventType::RightMouseDragged, CGMouseButton::Right)
        } else if (mask & BTN_OTHER_MASK) != 0 {
            (CGEventType::OtherMouseDragged, CGMouseButton::Center)
        } else {
            (CGEventType::MouseMoved, CGMouseButton::Left)
        }
    }
}

impl InputInjector for MacOsInputInjector {
    fn move_mouse_relative(&self, dx: f32, dy: f32) -> Result<(), HostError> {
        let src = Self::source()?;
        let (next, ev_type, cg_btn) = {
            let mut st = self.state.lock().unwrap();
            let cur = st.cursor_pos.unwrap_or_else(Self::current_cursor_pos);
            let next = Self::clamp_to_virtual_desktop(CGPoint::new(
                cur.x + f64::from(dx),
                cur.y + f64::from(dy),
            ));
            st.cursor_pos = Some(next);
            let (ev_type, cg_btn) = Self::move_event_type_for_buttons(st.pressed_buttons);
            (next, ev_type, cg_btn)
        };
        let ev = CGEvent::new_mouse_event(src, ev_type, next, cg_btn)
            .map_err(|_| HostError::Input("CGEvent::new_mouse_event failed".into()))?;
        ev.set_integer_value_field(EventField::MOUSE_EVENT_DELTA_X, dx.round() as i64);
        ev.set_integer_value_field(EventField::MOUSE_EVENT_DELTA_Y, dy.round() as i64);
        ev.post(CGEventTapLocation::HID);
        Ok(())
    }

    fn move_mouse_absolute(
        &self,
        norm_x: f32,
        norm_y: f32,
        display_id: u32,
    ) -> Result<(), HostError> {
        let src = Self::source()?;
        let disp = if display_id != 0
            && CGDisplay::active_displays()
                .ok()
                .is_some_and(|list| list.contains(&display_id))
        {
            CGDisplay::new(display_id)
        } else {
            CGDisplay::main()
        };
        let bounds = disp.bounds();
        let pt = CGPoint::new(
            bounds.origin.x + bounds.size.width * f64::from(norm_x.clamp(0.0, 1.0)),
            bounds.origin.y + bounds.size.height * f64::from(norm_y.clamp(0.0, 1.0)),
        );
        let (ev_type, cg_btn) = {
            let mut st = self.state.lock().unwrap();
            st.cursor_pos = Some(pt);
            Self::move_event_type_for_buttons(st.pressed_buttons)
        };
        let ev = CGEvent::new_mouse_event(src, ev_type, pt, cg_btn)
            .map_err(|_| HostError::Input("CGEvent::new_mouse_event failed".into()))?;
        ev.post(CGEventTapLocation::HID);
        Ok(())
    }

    fn mouse_button(&self, button: MouseButton, pressed: bool) -> Result<(), HostError> {
        let src = Self::source()?;
        let (pos, click_state) = {
            let mut st = self.state.lock().unwrap();
            let pos = st.cursor_pos.unwrap_or_else(Self::current_cursor_pos);
            let bit = match button {
                MouseButton::Left => BTN_LEFT_MASK,
                MouseButton::Right => BTN_RIGHT_MASK,
                MouseButton::Middle | MouseButton::SideBack | MouseButton::SideForward => {
                    BTN_OTHER_MASK
                }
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
            (pos, st.click_count.max(1))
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
        ev.post(CGEventTapLocation::HID);
        Ok(())
    }

    fn mouse_scroll(&self, delta_x: f32, delta_y: f32) -> Result<(), HostError> {
        if !delta_x.is_finite() || !delta_y.is_finite() {
            return Ok(());
        }
        let (px_x, px_y) = {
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
            (sx, sy)
        };
        if px_x == 0 && px_y == 0 {
            return Ok(());
        }
        let src = Self::source()?;
        // CoreGraphics wheel2 treats positive values as scroll-left (opposite of SDL/Windows/Linux
        // where positive `delta_x` means scroll-right), so negate `px_x` (Audit #13).
        let ev = CGEvent::new_scroll_event(src, ScrollEventUnit::PIXEL, 2, px_y, -px_x, 0)
            .map_err(|_| HostError::Input("CGEvent::new_scroll_event failed".into()))?;
        ev.post(CGEventTapLocation::HID);
        Ok(())
    }

    fn key_event(&self, hid_usage: u16, pressed: bool) -> Result<(), HostError> {
        let Some(vk) = hid_usage_to_macos_vk(hid_usage) else {
            return Ok(());
        };
        let src = Self::source()?;
        let ev = CGEvent::new_keyboard_event(src, vk, pressed)
            .map_err(|_| HostError::Input("CGEvent::new_keyboard_event failed".into()))?;
        ev.post(CGEventTapLocation::HID);
        Ok(())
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
