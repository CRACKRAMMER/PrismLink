use prismlink_client_core::{ClientHotkeySettings, KeyChord};
use sdl3::keyboard::{Keycode, Mod};

/// Actions triggered by customizable client-side hotkeys (zero hardcoded `Ctrl+Alt+Shift`!).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    ToggleHud,
    ToggleHudVisibility,
    ToggleMouseLock,
    ShowLauncher,
    Disconnect,
    ToggleMicMute,
    VoiceTyping,
    ToggleFullscreen,
    SwitchDisplay,
    ForceIdr,
    ToggleShortcutPassthrough,
    ToggleClipboard,
}

/// Evaluates SDL3 `Keycode` + `Mod` events against user-configured `ClientHotkeySettings`.
#[derive(Debug, Clone)]
pub struct HotkeyMatcher {
    settings: ClientHotkeySettings,
}

impl HotkeyMatcher {
    pub fn new(settings: ClientHotkeySettings) -> Self {
        Self { settings }
    }

    /// Match a non-repeating `KeyDown` event against all 10 discrete hotkey bindings.
    /// Returns `None` if no binding matches so the key passes cleanly to the remote Host
    /// (e.g., `Ctrl+Alt+Shift+Q` passes untouched when using `KdeSafe`!).
    pub fn match_action(&self, keycode: Option<Keycode>, keymod: Mod) -> Option<HotkeyAction> {
        let kc = keycode?;
        let table: &[(HotkeyAction, &KeyChord)] = &[
            (HotkeyAction::ToggleHud, &self.settings.toggle_hud),
            (
                HotkeyAction::ToggleHudVisibility,
                &self.settings.toggle_hud_visibility,
            ),
            (
                HotkeyAction::ToggleMouseLock,
                &self.settings.toggle_mouse_lock,
            ),
            (HotkeyAction::ShowLauncher, &self.settings.show_launcher),
            (HotkeyAction::Disconnect, &self.settings.disconnect),
            (HotkeyAction::ToggleMicMute, &self.settings.toggle_mic_mute),
            (HotkeyAction::VoiceTyping, &self.settings.voice_typing),
            (
                HotkeyAction::ToggleFullscreen,
                &self.settings.toggle_fullscreen,
            ),
            (HotkeyAction::SwitchDisplay, &self.settings.switch_display),
            (HotkeyAction::ForceIdr, &self.settings.force_idr),
            (
                HotkeyAction::ToggleShortcutPassthrough,
                &self.settings.toggle_shortcut_passthrough,
            ),
            (
                HotkeyAction::ToggleClipboard,
                &self.settings.toggle_clipboard,
            ),
        ];
        for &(action, chord) in table {
            if chord_matches_sdl(chord, kc, keymod) {
                return Some(action);
            }
        }
        None
    }

    /// Returns true if `keycode` matches the configured Push-to-Talk hold key (e.g., `RightAlt`).
    pub fn is_ptt_key(&self, keycode: Option<Keycode>) -> bool {
        let Some(kc) = keycode else {
            return false;
        };
        key_name_to_sdl(&self.settings.push_to_talk.key) == Some(kc)
    }

    /// Match a non-repeating key-down event specified by USB HID Usage Page 0x07 ID + modifier flags.
    /// Used by the macOS `CGEventTap` global shortcut grabber so PrismLink's own escape/control
    /// hotkeys always fire even while system shortcuts (`Cmd+Space`, `Cmd+Tab`) are intercepted.
    pub fn match_action_hid(
        &self,
        hid_usage: u16,
        ctrl: bool,
        alt: bool,
        shift: bool,
        super_key: bool,
    ) -> Option<HotkeyAction> {
        let table: &[(HotkeyAction, &KeyChord)] = &[
            (HotkeyAction::ToggleHud, &self.settings.toggle_hud),
            (
                HotkeyAction::ToggleHudVisibility,
                &self.settings.toggle_hud_visibility,
            ),
            (
                HotkeyAction::ToggleMouseLock,
                &self.settings.toggle_mouse_lock,
            ),
            (HotkeyAction::ShowLauncher, &self.settings.show_launcher),
            (HotkeyAction::Disconnect, &self.settings.disconnect),
            (HotkeyAction::ToggleMicMute, &self.settings.toggle_mic_mute),
            (HotkeyAction::VoiceTyping, &self.settings.voice_typing),
            (
                HotkeyAction::ToggleFullscreen,
                &self.settings.toggle_fullscreen,
            ),
            (HotkeyAction::SwitchDisplay, &self.settings.switch_display),
            (HotkeyAction::ForceIdr, &self.settings.force_idr),
            (
                HotkeyAction::ToggleShortcutPassthrough,
                &self.settings.toggle_shortcut_passthrough,
            ),
            (
                HotkeyAction::ToggleClipboard,
                &self.settings.toggle_clipboard,
            ),
        ];
        for &(action, chord) in table {
            if key_name_to_hid(&chord.key) == Some(hid_usage)
                && ctrl == chord.ctrl
                && alt == chord.alt
                && shift == chord.shift
                && super_key == chord.super_key
            {
                return Some(action);
            }
        }
        None
    }

    /// Returns true if `hid_usage` matches the configured Push-to-Talk hold key.
    pub fn is_ptt_hid(&self, hid_usage: u16) -> bool {
        key_name_to_hid(&self.settings.push_to_talk.key) == Some(hid_usage)
    }
}

pub fn key_name_to_hid(name: &str) -> Option<u16> {
    match name.trim().to_ascii_uppercase().as_str() {
        "A" => Some(0x04),
        "B" => Some(0x05),
        "C" => Some(0x06),
        "D" => Some(0x07),
        "E" => Some(0x08),
        "F" => Some(0x09),
        "G" => Some(0x0A),
        "H" => Some(0x0B),
        "I" => Some(0x0C),
        "J" => Some(0x0D),
        "K" => Some(0x0E),
        "L" => Some(0x0F),
        "M" => Some(0x10),
        "N" => Some(0x11),
        "O" => Some(0x12),
        "P" => Some(0x13),
        "Q" => Some(0x14),
        "R" => Some(0x15),
        "S" => Some(0x16),
        "T" => Some(0x17),
        "U" => Some(0x18),
        "V" => Some(0x19),
        "W" => Some(0x1A),
        "X" => Some(0x1B),
        "Y" => Some(0x1C),
        "Z" => Some(0x1D),
        "1" => Some(0x1E),
        "2" => Some(0x1F),
        "3" => Some(0x20),
        "4" => Some(0x21),
        "5" => Some(0x22),
        "6" => Some(0x23),
        "7" => Some(0x24),
        "8" => Some(0x25),
        "9" => Some(0x26),
        "0" => Some(0x27),
        "ESCAPE" | "ESC" => Some(0x29),
        "TAB" => Some(0x2B),
        "SPACE" => Some(0x2C),
        "BACKQUOTE" | "`" => Some(0x35),
        "F1" => Some(0x3A),
        "F2" => Some(0x3B),
        "F3" => Some(0x3C),
        "F4" => Some(0x3D),
        "F5" => Some(0x3E),
        "F6" => Some(0x3F),
        "F7" => Some(0x40),
        "F8" => Some(0x41),
        "F9" => Some(0x42),
        "F10" => Some(0x43),
        "F11" => Some(0x44),
        "F12" => Some(0x45),
        "PAUSE" => Some(0x48),
        "INSERT" => Some(0x49),
        "HOME" => Some(0x4A),
        "END" => Some(0x4D),
        "LEFTCTRL" | "LCTRL" | "CONTROLLEFT" => Some(0xE0),
        "LEFTALT" | "LALT" | "ALTLEFT" => Some(0xE2),
        "RIGHTCTRL" | "RCTRL" | "CONTROLRIGHT" => Some(0xE4),
        "RIGHTALT" | "RALT" | "ALTRIGHT" => Some(0xE6),
        _ => None,
    }
}

pub fn chord_matches_sdl(chord: &KeyChord, keycode: Keycode, keymod: Mod) -> bool {
    let Some(expected_kc) = key_name_to_sdl(&chord.key) else {
        return false;
    };
    if keycode != expected_kc {
        return false;
    }
    let ctrl = keymod.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD);
    let alt = keymod.intersects(Mod::LALTMOD | Mod::RALTMOD);
    let shift = keymod.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD);
    let super_key = keymod.intersects(Mod::LGUIMOD | Mod::RGUIMOD);

    ctrl == chord.ctrl && alt == chord.alt && shift == chord.shift && super_key == chord.super_key
}

pub fn key_name_to_sdl(name: &str) -> Option<Keycode> {
    let n = name.trim();
    match n.to_ascii_uppercase().as_str() {
        "A" => Some(Keycode::A),
        "B" => Some(Keycode::B),
        "C" => Some(Keycode::C),
        "D" => Some(Keycode::D),
        "E" => Some(Keycode::E),
        "F" => Some(Keycode::F),
        "G" => Some(Keycode::G),
        "H" => Some(Keycode::H),
        "I" => Some(Keycode::I),
        "J" => Some(Keycode::J),
        "K" => Some(Keycode::K),
        "L" => Some(Keycode::L),
        "M" => Some(Keycode::M),
        "N" => Some(Keycode::N),
        "O" => Some(Keycode::O),
        "P" => Some(Keycode::P),
        "Q" => Some(Keycode::Q),
        "R" => Some(Keycode::R),
        "S" => Some(Keycode::S),
        "T" => Some(Keycode::T),
        "U" => Some(Keycode::U),
        "V" => Some(Keycode::V),
        "W" => Some(Keycode::W),
        "X" => Some(Keycode::X),
        "Y" => Some(Keycode::Y),
        "Z" => Some(Keycode::Z),
        "0" => Some(Keycode::_0),
        "1" => Some(Keycode::_1),
        "2" => Some(Keycode::_2),
        "3" => Some(Keycode::_3),
        "4" => Some(Keycode::_4),
        "5" => Some(Keycode::_5),
        "6" => Some(Keycode::_6),
        "7" => Some(Keycode::_7),
        "8" => Some(Keycode::_8),
        "9" => Some(Keycode::_9),
        "F1" => Some(Keycode::F1),
        "F2" => Some(Keycode::F2),
        "F3" => Some(Keycode::F3),
        "F4" => Some(Keycode::F4),
        "F5" => Some(Keycode::F5),
        "F6" => Some(Keycode::F6),
        "F7" => Some(Keycode::F7),
        "F8" => Some(Keycode::F8),
        "F9" => Some(Keycode::F9),
        "F10" => Some(Keycode::F10),
        "F11" => Some(Keycode::F11),
        "F12" => Some(Keycode::F12),
        "RIGHTALT" | "RALT" | "ALTRIGHT" => Some(Keycode::RAlt),
        "LEFTALT" | "LALT" | "ALTLEFT" => Some(Keycode::LAlt),
        "RIGHTCTRL" | "RCTRL" | "CONTROLRIGHT" => Some(Keycode::RCtrl),
        "LEFTCTRL" | "LCTRL" | "CONTROLLEFT" => Some(Keycode::LCtrl),
        "SPACE" => Some(Keycode::Space),
        "TAB" => Some(Keycode::Tab),
        "ESCAPE" | "ESC" => Some(Keycode::Escape),
        "BACKQUOTE" | "`" => Some(Keycode::Grave),
        "PAUSE" => Some(Keycode::Pause),
        "INSERT" => Some(Keycode::Insert),
        "HOME" => Some(Keycode::Home),
        "END" => Some(Keycode::End),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kde_safe_preset_intercepts_ctrl_shift_f_keys_and_passes_ctrl_alt_shift_through() {
        let matcher = HotkeyMatcher::new(ClientHotkeySettings::preset_kde_safe());
        let ctrl_shift = Mod::LCTRLMOD | Mod::LSHIFTMOD;
        let ctrl_alt_shift = Mod::LCTRLMOD | Mod::LALTMOD | Mod::LSHIFTMOD;

        // KDE-safe preset uses Ctrl+Shift+F1..F9 (zero desktop/chord collisions)
        assert_eq!(
            matcher.match_action(Some(Keycode::F1), ctrl_shift),
            Some(HotkeyAction::ToggleHud)
        );
        assert_eq!(
            matcher.match_action(Some(Keycode::F10), ctrl_shift),
            Some(HotkeyAction::ToggleHudVisibility)
        );
        assert_eq!(
            matcher.match_action_hid(0x43, true, false, true, false),
            Some(HotkeyAction::ToggleHudVisibility)
        );
        assert_eq!(
            matcher.match_action(Some(Keycode::F3), ctrl_shift),
            Some(HotkeyAction::Disconnect)
        );
        assert!(matcher.is_ptt_key(Some(Keycode::RAlt)));

        // Ctrl+Alt+Shift+Q / Z / P MUST NOT be intercepted under KdeSafe!
        assert_eq!(matcher.match_action(Some(Keycode::Q), ctrl_alt_shift), None);
        assert_eq!(matcher.match_action(Some(Keycode::Z), ctrl_alt_shift), None);
        assert_eq!(matcher.match_action(Some(Keycode::P), ctrl_alt_shift), None);
    }

    #[test]
    fn default_preset_matches_ctrl_alt_shift_p_q_z_v() {
        let matcher = HotkeyMatcher::new(ClientHotkeySettings::default());
        let ctrl_alt_shift = Mod::LCTRLMOD | Mod::LALTMOD | Mod::LSHIFTMOD;
        assert_eq!(
            matcher.match_action(Some(Keycode::P), ctrl_alt_shift),
            Some(HotkeyAction::ToggleHud)
        );
        assert_eq!(
            matcher.match_action(Some(Keycode::H), ctrl_alt_shift),
            Some(HotkeyAction::ToggleHudVisibility)
        );
        assert_eq!(
            matcher.match_action_hid(0x0B, true, true, true, false),
            Some(HotkeyAction::ToggleHudVisibility)
        );
        assert_eq!(
            matcher.match_action(Some(Keycode::Q), ctrl_alt_shift),
            Some(HotkeyAction::Disconnect)
        );
        assert_eq!(
            matcher.match_action(Some(Keycode::Z), ctrl_alt_shift),
            Some(HotkeyAction::ToggleMouseLock)
        );
        assert_eq!(
            matcher.match_action(Some(Keycode::V), ctrl_alt_shift),
            Some(HotkeyAction::VoiceTyping)
        );
        assert_eq!(
            matcher.match_action(Some(Keycode::B), ctrl_alt_shift),
            Some(HotkeyAction::ShowLauncher)
        );
        assert_eq!(
            matcher.match_action_hid(0x05, true, true, true, false),
            Some(HotkeyAction::ShowLauncher)
        );

        let kde_matcher = HotkeyMatcher::new(ClientHotkeySettings::preset_kde_safe());
        let ctrl_shift = Mod::LCTRLMOD | Mod::LSHIFTMOD;
        assert_eq!(
            kde_matcher.match_action(Some(Keycode::F11), ctrl_shift),
            Some(HotkeyAction::ShowLauncher)
        );
        assert_eq!(
            kde_matcher.match_action_hid(0x44, true, false, true, false),
            Some(HotkeyAction::ShowLauncher)
        );
    }
}
