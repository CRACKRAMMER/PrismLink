//! Linux `/dev/uinput` virtual keyboard + relative/absolute mouse injector for SDDM greeter mode.
//!
//! Thin delegation to the shared `prismlink-uinput-linux` crate (also reused by Android Tier 2 Root).

pub use prismlink_uinput_linux::{UinputKbmInjector, mouse_button_to_evdev, norm_to_uinput_abs};

#[cfg(test)]
pub(crate) fn quantize_scroll_ticks(delta: f32) -> i32 {
    if !delta.is_finite() || delta.abs() < 0.01 {
        return 0;
    }
    let rounded = delta.round() as i32;
    if rounded != 0 {
        rounded.clamp(-20, 20)
    } else if delta > 0.0 {
        1
    } else {
        -1
    }
}

#[cfg(test)]
mod tests {
    use prismlink_media_common::MouseButton;
    use prismlink_uinput_linux::ABS_MAX;

    use super::*;

    #[test]
    fn norm_to_uinput_abs_clamps_cleanly() {
        assert_eq!(norm_to_uinput_abs(0.0), 0);
        assert_eq!(norm_to_uinput_abs(1.0), ABS_MAX);
        assert_eq!(norm_to_uinput_abs(0.5), 32_768);
        assert_eq!(norm_to_uinput_abs(-2.0), 0);
        assert_eq!(norm_to_uinput_abs(5.0), ABS_MAX);
        assert_eq!(norm_to_uinput_abs(f32::NAN), 0);
    }

    #[test]
    fn mouse_button_and_scroll_quantization_are_consistent() {
        assert_eq!(mouse_button_to_evdev(MouseButton::Left), 0x110);
        assert_eq!(mouse_button_to_evdev(MouseButton::Right), 0x111);
        assert_eq!(mouse_button_to_evdev(MouseButton::SideForward), 0x114);
        assert_eq!(quantize_scroll_ticks(0.0), 0);
        assert_eq!(quantize_scroll_ticks(0.25), 1);
        assert_eq!(quantize_scroll_ticks(-0.25), -1);
        assert_eq!(quantize_scroll_ticks(99.0), 20);
        assert_eq!(quantize_scroll_ticks(-99.0), -20);
    }
}
