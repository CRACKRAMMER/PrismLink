use core_graphics::display::CGDisplay;
use core_graphics::event::{
    CGEvent, CGEventTapLocation, CGEventType, CGMouseButton, EventField, ScrollEventUnit,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::CGPoint;
use prismlink_host_core::{HostError, InputInjector};
use prismlink_media_common::MouseButton;

use crate::keymap::hid_usage_to_macos_vk;

/// macOS `CGEventPost` input injector supporting true relative mouse deltas
/// (`kCGMouseEventDeltaX` / `kCGMouseEventDeltaY`), USB HID -> macOS Virtual KeyCodes,
/// and Unicode ASR text injection.
#[derive(Debug, Default)]
pub struct MacOsInputInjector;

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
}

impl InputInjector for MacOsInputInjector {
    fn move_mouse_relative(&self, dx: f32, dy: f32) -> Result<(), HostError> {
        let src = Self::source()?;
        let cur = Self::current_cursor_pos();
        let next = CGPoint::new(cur.x + f64::from(dx), cur.y + f64::from(dy));
        let ev = CGEvent::new_mouse_event(src, CGEventType::MouseMoved, next, CGMouseButton::Left)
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
        let ev = CGEvent::new_mouse_event(src, CGEventType::MouseMoved, pt, CGMouseButton::Left)
            .map_err(|_| HostError::Input("CGEvent::new_mouse_event failed".into()))?;
        ev.post(CGEventTapLocation::HID);
        Ok(())
    }

    fn mouse_button(&self, button: MouseButton, pressed: bool) -> Result<(), HostError> {
        let src = Self::source()?;
        let pos = Self::current_cursor_pos();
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
        if let Some(btn_num) = other_num {
            ev.set_integer_value_field(EventField::MOUSE_EVENT_BUTTON_NUMBER, btn_num);
        }
        ev.post(CGEventTapLocation::HID);
        Ok(())
    }

    fn mouse_scroll(&self, delta_x: f32, delta_y: f32) -> Result<(), HostError> {
        let src = Self::source()?;
        let ev = CGEvent::new_scroll_event(
            src,
            ScrollEventUnit::PIXEL,
            2,
            (delta_y * 15.0).round() as i32,
            (delta_x * 15.0).round() as i32,
            0,
        )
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
