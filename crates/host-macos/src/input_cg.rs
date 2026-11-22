use core_graphics::display::CGDisplay;
use core_graphics::event::{
    CGEvent, CGEventTapLocation, CGEventType, CGMouseButton, EventField, ScrollEventUnit,
};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use core_graphics::geometry::CGPoint;
use prismlink_host_core::{HostError, InputInjector};
use prismlink_media_common::MouseButton;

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
        CGEvent::new(CGEventSource::new(CGEventSourceStateID::CombinedSessionState).unwrap())
            .map(|ev| ev.location())
            .unwrap_or_else(|_| CGPoint::new(0.0, 0.0))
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
        _display_id: u32,
    ) -> Result<(), HostError> {
        let src = Self::source()?;
        let main = CGDisplay::main();
        let bounds = main.bounds();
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
        let (ev_type, cg_btn) = match (button, pressed) {
            (MouseButton::Left, true) => (CGEventType::LeftMouseDown, CGMouseButton::Left),
            (MouseButton::Left, false) => (CGEventType::LeftMouseUp, CGMouseButton::Left),
            (MouseButton::Right, true) => (CGEventType::RightMouseDown, CGMouseButton::Right),
            (MouseButton::Right, false) => (CGEventType::RightMouseUp, CGMouseButton::Right),
            (_, true) => (CGEventType::OtherMouseDown, CGMouseButton::Center),
            (_, false) => (CGEventType::OtherMouseUp, CGMouseButton::Center),
        };
        let ev = CGEvent::new_mouse_event(src, ev_type, pos, cg_btn)
            .map_err(|_| HostError::Input("CGEvent::new_mouse_event failed".into()))?;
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
        let src = Self::source()?;
        let ev = CGEvent::new_keyboard_event(src, 0, true)
            .map_err(|_| HostError::Input("CGEvent::new_keyboard_event failed".into()))?;
        ev.set_string(text);
        ev.post(CGEventTapLocation::HID);
        Ok(())
    }
}

/// USB HID Usage Page 0x07 -> macOS Carbon/HIToolbox Virtual KeyCode mapping.
fn hid_usage_to_macos_vk(hid: u16) -> Option<u16> {
    match hid {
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
        0x28 => Some(0x24), // Return
        0x29 => Some(0x35), // Escape
        0x2A => Some(0x33), // Delete/Backspace
        0x2B => Some(0x30), // Tab
        0x2C => Some(0x31), // Space
        0x4F => Some(0x7C), // RightArrow
        0x50 => Some(0x7B), // LeftArrow
        0x51 => Some(0x7D), // DownArrow
        0x52 => Some(0x7E), // UpArrow
        0xE0 => Some(0x3B), // LCtrl
        0xE1 => Some(0x38), // LShift
        0xE2 => Some(0x3A), // LOption
        0xE3 => Some(0x37), // LCommand
        _ => None,
    }
}
