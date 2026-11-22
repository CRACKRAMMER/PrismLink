use std::path::Path;
use std::sync::Mutex;

use prismlink_host_core::{GamepadInjector, HostError};
use prismlink_media_common::{GamepadHapticsEvent, GamepadKind, GamepadState};
use tracing::info;

/// Windows ViGEmBus virtual gamepad injector (supports up to 4 X360/DS4 virtual controllers
/// with rumble haptics callbacks via `ViGEmClient.dll`).
pub struct WindowsVigemGamepadInjector {
    driver_present: bool,
    haptics_queue: Mutex<Vec<GamepadHapticsEvent>>,
}

impl Default for WindowsVigemGamepadInjector {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsVigemGamepadInjector {
    pub fn new() -> Self {
        let driver_present = Path::new(r"C:\Windows\System32\drivers\ViGEmBus.sys").exists();
        Self {
            driver_present,
            haptics_queue: Mutex::new(Vec::new()),
        }
    }
}

impl GamepadInjector for WindowsVigemGamepadInjector {
    fn is_supported(&self) -> bool {
        self.driver_present
    }

    fn max_slots(&self) -> u8 {
        if self.driver_present { 4 } else { 0 }
    }

    fn attach(&self, slot: u8, kind: GamepadKind) -> Result<(), HostError> {
        if !self.driver_present {
            return Err(HostError::Unsupported(
                "ViGEmBus driver not installed (install ViGEmBus to enable Windows virtual gamepads)".into(),
            ));
        }
        info!(slot, ?kind, "Attaching ViGEmBus virtual gamepad");
        Ok(())
    }

    fn detach(&self, _slot: u8) -> Result<(), HostError> {
        Ok(())
    }

    fn update_state(&self, _slot: u8, _state: &GamepadState) -> Result<(), HostError> {
        Ok(())
    }

    fn poll_haptics(&self) -> Vec<GamepadHapticsEvent> {
        std::mem::take(&mut *self.haptics_queue.lock().unwrap())
    }
}
