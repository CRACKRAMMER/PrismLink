//! Android Host Tier 1 (`InputManager.injectInputEvent(displayId)`) & Tier 2 (Root `/dev/uinput`
//! on physical screen + `InputManager(displayId)` on independent VirtualDisplay) input router,
//! plus unified UTF-8 / Chinese text injection bridge (clipboard sync + paste shortcut + IME hook).

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use prismlink_host_core::{HostError, InputInjector};
use prismlink_media_common::MouseButton;
pub use prismlink_uinput_linux::DisplayRotation;
#[cfg(any(target_os = "linux", target_os = "android"))]
use prismlink_uinput_linux::{UinputDeviceOptions, UinputKbmInjector};
use serde::{Deserialize, Serialize};

/// Strictly privileged Android Host tiers (NO unprivileged fallback tier permitted!).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AndroidPrivilegeTier {
    /// Tier 1a: Built-in Wireless ADB (`app_process`, UID 2000).
    Tier1ShellAdb,
    /// Tier 1b: Shizuku `UserService` (UID 2000).
    Tier1Shizuku,
    /// Tier 2: Root / KernelSU (UID 0) — unlocks FLAG_SECURE bypass & `/dev/uinput`.
    Tier2Root,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputRouteTarget {
    /// Routed via Binder IPC to `privileged-daemon`'s `InputManager.injectInputEvent(..., displayId)`.
    BinderInputManager { display_id: u32 },
    /// Routed directly via Linux `/dev/uinput` on Tier 2 Root physical display ONLY (`display_id == 0`).
    RootUinputPhysical,
}

/// Deterministic input target routing invariant:
/// - Independent `VirtualDisplay` (`display_id > 0`) MUST ALWAYS route to `BinderInputManager(display_id)`,
///   even under Tier 2 Root, so `/dev/uinput` never misfires onto the physical screen!
/// - Physical display (`display_id == 0`) uses `RootUinputPhysical` when Tier 2 Root + uinput available,
///   otherwise `BinderInputManager(0)`.
pub fn select_android_input_route(
    tier: AndroidPrivilegeTier,
    display_id: u32,
    root_uinput_available: bool,
) -> InputRouteTarget {
    if display_id > 0 {
        InputRouteTarget::BinderInputManager { display_id }
    } else if tier == AndroidPrivilegeTier::Tier2Root && root_uinput_available {
        InputRouteTarget::RootUinputPhysical
    } else {
        InputRouteTarget::BinderInputManager { display_id: 0 }
    }
}

/// Low-level Binder IPC bridge to `privileged-daemon`'s `InputCompat` + optional IME commitText hook.
pub trait AndroidPrivilegedInputSink: Send + Sync {
    fn inject_key(&self, hid_usage: u16, pressed: bool, display_id: u32) -> Result<(), String>;
    fn inject_pointer_move(&self, norm_x: f32, norm_y: f32, display_id: u32) -> Result<(), String>;
    fn inject_pointer_button(
        &self,
        button: MouseButton,
        pressed: bool,
        display_id: u32,
    ) -> Result<(), String>;
    fn inject_scroll(&self, dx: f32, dy: f32, display_id: u32) -> Result<(), String>;
    /// Optional Chinese / UTF-8 text commit via clipboard+paste or minimal `PrismLinkImeService`.
    fn set_clipboard_and_paste(&self, utf8_text: &str, display_id: u32) -> Result<(), String>;
    /// Optional direct `PrismLinkImeService.commitText()` hook for fields disabling paste.
    fn ime_commit_text(&self, _utf8_text: &str) -> Result<bool, String> {
        Ok(false)
    }
    /// Atomically release all currently held keys & active touch gestures on disconnect/handoff.
    fn release_all_inputs(&self, _display_id: u32) -> Result<(), String> {
        Ok(())
    }
    /// Dispatch Android-specific navigation / hardware / screen-off special actions.
    fn inject_special_action(&self, _action: &str, _display_id: u32) -> Result<bool, String> {
        Ok(false)
    }
}

/// Thread-safe Android Host `InputInjector` bridging `host-core` to Tier 1 Binder / Tier 2 Root uinput.
pub struct AndroidInputRouter {
    tier: AndroidPrivilegeTier,
    active_display_id: AtomicU32,
    prefer_ime_commit: AtomicBool,
    binder_sink: Arc<dyn AndroidPrivilegedInputSink>,
    root_uinput: Option<Arc<dyn InputInjector>>,
    cursor_norm: Mutex<(f32, f32)>,
    display_dims: Mutex<(f32, f32)>,
    held_keys: Mutex<HashSet<(u32, u16)>>,
    held_buttons: Mutex<HashSet<(u32, MouseButton)>>,
}

impl AndroidInputRouter {
    pub fn new(
        tier: AndroidPrivilegeTier,
        initial_display_id: u32,
        binder_sink: Arc<dyn AndroidPrivilegedInputSink>,
        root_uinput: Option<Arc<dyn InputInjector>>,
    ) -> Self {
        Self {
            tier,
            active_display_id: AtomicU32::new(initial_display_id),
            prefer_ime_commit: AtomicBool::new(false),
            binder_sink,
            root_uinput,
            cursor_norm: Mutex::new((0.5, 0.5)),
            display_dims: Mutex::new((1080.0, 2400.0)),
            held_keys: Mutex::new(HashSet::new()),
            held_buttons: Mutex::new(HashSet::new()),
        }
    }

    pub fn set_display_dimensions(&self, width: u32, height: u32) {
        if width > 0 && height > 0 {
            *self.display_dims.lock().unwrap() = (width as f32, height as f32);
        }
    }

    pub fn set_active_display_id(&self, display_id: u32) {
        self.active_display_id.store(display_id, Ordering::Release);
    }

    pub fn active_display_id(&self) -> u32 {
        self.active_display_id.load(Ordering::Acquire)
    }

    pub fn set_prefer_ime_commit(&self, prefer: bool) {
        self.prefer_ime_commit.store(prefer, Ordering::Release);
    }

    /// Open the shared kernel `/dev/uinput` KBM + `ABS_MT_*` multi-touch device for Android
    /// Tier 2 Root physical screen injection (UID 0). Never used for independent `VirtualDisplay`.
    #[cfg(any(target_os = "linux", target_os = "android"))]
    pub fn open_tier2_root_uinput(
        rotation: DisplayRotation,
    ) -> Result<Arc<UinputKbmInjector>, HostError> {
        let opts = UinputDeviceOptions::android_root_touch_kbm(rotation);
        Ok(Arc::new(UinputKbmInjector::with_options(&opts)?))
    }

    pub fn current_route(&self, display_id: u32) -> InputRouteTarget {
        select_android_input_route(self.tier, display_id, self.root_uinput.is_some())
    }
}

impl InputInjector for AndroidInputRouter {
    fn move_mouse_relative(&self, dx: f32, dy: f32) -> Result<(), HostError> {
        if !dx.is_finite() || !dy.is_finite() {
            return Ok(());
        }
        let did = self.active_display_id();
        match self.current_route(did) {
            InputRouteTarget::RootUinputPhysical => {
                if let Some(ref u) = self.root_uinput {
                    return u.move_mouse_relative(dx, dy);
                }
            }
            InputRouteTarget::BinderInputManager { display_id } => {
                let (dw, dh) = *self.display_dims.lock().unwrap();
                let (nx, ny) = {
                    let mut pos = self.cursor_norm.lock().unwrap();
                    if !pos.0.is_finite() {
                        pos.0 = 0.5;
                    }
                    if !pos.1.is_finite() {
                        pos.1 = 0.5;
                    }
                    pos.0 = (pos.0 + dx / dw.max(1.0)).clamp(0.0, 1.0);
                    pos.1 = (pos.1 + dy / dh.max(1.0)).clamp(0.0, 1.0);
                    *pos
                };
                self.binder_sink
                    .inject_pointer_move(nx, ny, display_id)
                    .map_err(HostError::Input)?;
            }
        }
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
        let effective_did = if display_id == 0 {
            self.active_display_id()
        } else {
            display_id
        };
        let nx = norm_x.clamp(0.0, 1.0);
        let ny = norm_y.clamp(0.0, 1.0);
        *self.cursor_norm.lock().unwrap() = (nx, ny);

        match self.current_route(effective_did) {
            InputRouteTarget::RootUinputPhysical => {
                if let Some(ref u) = self.root_uinput {
                    return u.move_mouse_absolute(nx, ny, 0);
                }
            }
            InputRouteTarget::BinderInputManager { display_id: did } => {
                self.binder_sink
                    .inject_pointer_move(nx, ny, did)
                    .map_err(HostError::Input)?;
            }
        }
        Ok(())
    }

    fn mouse_button(&self, button: MouseButton, pressed: bool) -> Result<(), HostError> {
        let did = self.active_display_id();
        {
            let mut held = self.held_buttons.lock().unwrap();
            if pressed {
                held.insert((did, button));
            } else {
                held.retain(|&(_, b)| b != button);
            }
        }
        match self.current_route(did) {
            InputRouteTarget::RootUinputPhysical => {
                if let Some(ref u) = self.root_uinput {
                    return u.mouse_button(button, pressed);
                }
            }
            InputRouteTarget::BinderInputManager { display_id } => {
                self.binder_sink
                    .inject_pointer_button(button, pressed, display_id)
                    .map_err(HostError::Input)?;
            }
        }
        Ok(())
    }

    fn mouse_scroll(&self, delta_x: f32, delta_y: f32) -> Result<(), HostError> {
        let did = self.active_display_id();
        match self.current_route(did) {
            InputRouteTarget::RootUinputPhysical => {
                if let Some(ref u) = self.root_uinput {
                    return u.mouse_scroll(delta_x, delta_y);
                }
            }
            InputRouteTarget::BinderInputManager { display_id } => {
                self.binder_sink
                    .inject_scroll(delta_x, delta_y, display_id)
                    .map_err(HostError::Input)?;
            }
        }
        Ok(())
    }

    fn key_event(&self, hid_usage: u16, pressed: bool) -> Result<(), HostError> {
        let did = self.active_display_id();
        {
            let mut held = self.held_keys.lock().unwrap();
            if pressed {
                held.insert((did, hid_usage));
            } else {
                held.retain(|&(_, k)| k != hid_usage);
            }
        }
        match self.current_route(did) {
            InputRouteTarget::RootUinputPhysical => {
                if let Some(ref u) = self.root_uinput {
                    return u.key_event(hid_usage, pressed);
                }
            }
            InputRouteTarget::BinderInputManager { display_id } => {
                self.binder_sink
                    .inject_key(hid_usage, pressed, display_id)
                    .map_err(HostError::Input)?;
            }
        }
        Ok(())
    }

    fn release_all_keys(&self) -> Result<(), HostError> {
        let keys: Vec<(u32, u16)> = self.held_keys.lock().unwrap().drain().collect();
        let active_did = self.active_display_id();
        if let Some(ref u) = self.root_uinput {
            let _ = u.release_all_keys();
        }
        let mut touched_displays = HashSet::from([active_did]);
        for (did, hid) in keys {
            touched_displays.insert(did);
            let _ = self.binder_sink.inject_key(hid, false, did);
        }
        for did in touched_displays {
            let _ = self.binder_sink.release_all_inputs(did);
        }
        Ok(())
    }

    fn release_all_mouse_buttons(&self) -> Result<(), HostError> {
        let buttons: Vec<(u32, MouseButton)> = self.held_buttons.lock().unwrap().drain().collect();
        let active_did = self.active_display_id();
        if let Some(ref u) = self.root_uinput {
            let _ = u.release_all_mouse_buttons();
        }
        let mut touched_displays = HashSet::from([active_did]);
        for (did, btn) in buttons {
            touched_displays.insert(did);
            let _ = self.binder_sink.inject_pointer_button(btn, false, did);
        }
        for did in touched_displays {
            let _ = self.binder_sink.release_all_inputs(did);
        }
        Ok(())
    }

    /// Unified Chinese / UTF-8 text injection bridge:
    /// 1. If minimal auxiliary IME (`PrismLinkImeService`) is enabled, try `commitText()`.
    /// 2. Otherwise sync text to Android clipboard and inject paste shortcut (`KEYCODE_PASTE` / `Ctrl+V`).
    fn inject_utf8_text(&self, text: &str) -> Result<(), HostError> {
        if text.is_empty() {
            return Ok(());
        }
        if self.prefer_ime_commit.load(Ordering::Acquire)
            && self.binder_sink.ime_commit_text(text).unwrap_or(false)
        {
            return Ok(());
        }
        let did = self.active_display_id();
        self.binder_sink
            .set_clipboard_and_paste(text, did)
            .map_err(HostError::Input)
    }

    fn inject_special_action(
        &self,
        action: prismlink_protocol::proto::SpecialKeyAction,
    ) -> Result<bool, HostError> {
        use prismlink_protocol::proto::SpecialKeyAction::*;
        let wire = match action {
            AndroidBack => "android_back",
            AndroidHome => "android_home",
            AndroidRecents => "android_recents",
            AndroidPower => "android_power",
            AndroidVolumeUp => "android_volume_up",
            AndroidVolumeDown => "android_volume_down",
            AndroidNotifications => "android_notifications",
            AndroidToggleScreenOff => "android_toggle_screen_off",
            _ => return Ok(false),
        };
        let did = self.active_display_id();
        self.binder_sink
            .inject_special_action(wire, did)
            .map_err(HostError::Input)
    }
}
