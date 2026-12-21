//! Shared Linux & Android Tier 2 Root `/dev/uinput` keyboard, mouse, and `ABS_MT_*` multi-touch
//! input injection crate (`prismlink-uinput-linux`).

#[cfg(any(target_os = "linux", target_os = "android"))]
pub mod device;
pub mod keymap;
pub mod multitouch;

#[cfg(any(target_os = "linux", target_os = "android"))]
pub use device::{UinputDeviceOptions, UinputKbmInjector, mouse_button_to_evdev};
pub use keymap::{ascii_to_evdev, hid_usage_to_evdev};
pub use multitouch::{
    ABS_MAX, ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_SLOT, ABS_MT_TRACKING_ID, BTN_TOUCH,
    DisplayRotation, MAX_MT_SLOTS, MultiTouchSlotTable, norm_to_uinput_abs,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotation_matrix_forms_exact_c4_group_for_all_orientations() {
        let (x, y) = (0.25f32, 0.75f32);
        let (x90, y90) = DisplayRotation::Deg90.transform_norm(x, y);
        assert!((x90 - 0.25).abs() < 1e-6);
        assert!((y90 - 0.25).abs() < 1e-6);

        // Applying Deg90 four times returns exact identity
        let mut p = (0.2f32, 0.8f32);
        for _ in 0..4 {
            p = DisplayRotation::Deg90.transform_norm(p.0, p.1);
        }
        assert!((p.0 - 0.2).abs() < 1e-6);
        assert!((p.1 - 0.8).abs() < 1e-6);

        // Deg90 followed by Deg270 is exact identity
        let p1 = DisplayRotation::Deg90.transform_norm(0.3, 0.6);
        let p2 = DisplayRotation::Deg270.transform_norm(p1.0, p1.1);
        assert!((p2.0 - 0.3).abs() < 1e-6);
        assert!((p2.1 - 0.6).abs() < 1e-6);

        // Relative delta rotation preserves magnitude
        assert_eq!(
            DisplayRotation::Deg90.transform_rel_delta(10.0, 2.0),
            (-2.0, 10.0)
        );
        assert_eq!(
            DisplayRotation::Deg180.transform_rel_delta(10.0, 2.0),
            (-10.0, -2.0)
        );
        assert_eq!(
            DisplayRotation::Deg270.transform_rel_delta(10.0, 2.0),
            (2.0, -10.0)
        );
    }

    #[test]
    fn multitouch_protocol_b_slots_and_atomic_release_all() {
        let mut mt = MultiTouchSlotTable::new();
        let down1 = mt.touch_down(100, 0.1, 0.2, DisplayRotation::Deg0);
        assert_eq!(mt.active_count(), 1);
        assert!(
            down1
                .iter()
                .any(|&(t, c, v)| t == 0x01 && c == BTN_TOUCH && v == 1)
        );
        assert!(
            down1
                .iter()
                .any(|&(t, c, v)| t == 0x03 && c == ABS_MT_SLOT && v == 0)
        );

        // Second finger allocates slot 1 without re-emitting BTN_TOUCH
        let down2 = mt.touch_down(200, 0.9, 0.8, DisplayRotation::Deg90);
        assert_eq!(mt.active_count(), 2);
        assert!(!down2.iter().any(|&(_, c, _)| c == BTN_TOUCH));
        assert!(
            down2
                .iter()
                .any(|&(t, c, v)| t == 0x03 && c == ABS_MT_SLOT && v == 1)
        );

        // Move finger 1
        let mv = mt.touch_move(100, 0.5, 0.5, DisplayRotation::Deg0);
        assert!(
            mv.iter()
                .any(|&(t, c, v)| t == 0x03 && c == ABS_MT_POSITION_X && v == 32_768)
        );

        // Atomic release_all clears both slots and emits BTN_TOUCH=0 (zero ghost fingers!)
        let rel = mt.release_all();
        assert_eq!(mt.active_count(), 0);
        assert_eq!(
            rel.iter()
                .filter(|&&(t, c, v)| t == 0x03 && c == ABS_MT_TRACKING_ID && v == -1)
                .count(),
            2
        );
        assert!(
            rel.iter()
                .any(|&(t, c, v)| t == 0x01 && c == BTN_TOUCH && v == 0)
        );
    }

    #[test]
    fn keymap_and_abs_clamping_match_linux_evdev_parity() {
        assert_eq!(hid_usage_to_evdev(0x04), Some(30)); // A
        assert_eq!(hid_usage_to_evdev(0x28), Some(28)); // Enter
        assert_eq!(ascii_to_evdev('A'), Some((30, true)));
        assert_eq!(ascii_to_evdev('a'), Some((30, false)));
        assert_eq!(norm_to_uinput_abs(-1.0), 0);
        assert_eq!(norm_to_uinput_abs(2.0), ABS_MAX);
        assert_eq!(norm_to_uinput_abs(f32::NAN), 0);
    }
}
