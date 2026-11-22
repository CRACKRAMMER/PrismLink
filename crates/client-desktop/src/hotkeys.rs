use prismlink_client_core::{ClientHotkeySettings, KeyChord};
use sdl3::keyboard::{Keycode, Mod};

/// Actions triggered by customizable client-side hotkeys (zero hardcoded `Ctrl+Alt+Shift`!).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    ToggleHud,
    ToggleMouseLock,
    Disconnect,
    ToggleMicMute,
    VoiceTyping,
    ToggleFullscreen,
    SwitchDisplay,
    ForceIdr,
    ToggleShortcutPassthrough,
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

    /// Match a non-repeating `KeyDown` event against all 9 discrete hotkey bindings.
    /// Returns `None` if no binding matches so the key passes cleanly to the remote Host
    /// (e.g., `Ctrl+Alt+Shift+Q` passes untouched when using `KdeSafe`!).
    pub fn match_action(&self, keycode: Option<Keycode>, keymod: Mod) -> Option<HotkeyAction> {
        let kc = keycode?;
        let table: &[(HotkeyAction, &KeyChord)] = &[
            (HotkeyAction::ToggleHud, &self.settings.toggle_hud),
            (
                HotkeyAction::ToggleMouseLock,
                &self.settings.toggle_mouse_lock,
            ),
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
    }
}
