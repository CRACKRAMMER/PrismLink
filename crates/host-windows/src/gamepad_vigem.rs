use std::collections::VecDeque;
use std::ffi::c_void;
use std::path::Path;
use std::sync::{Arc, Mutex};

use prismlink_host_core::{GamepadInjector, HostError};
use prismlink_media_common::{GamepadHapticsEvent, GamepadKind, GamepadState};
use tracing::{info, warn};
use windows::Win32::Foundation::{FreeLibrary, HMODULE};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::core::{PCSTR, PCWSTR};

use crate::keymap::gamepad_buttons_to_xusb;

const VIGEM_ERROR_NONE: u32 = 0x2000_0000;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct XusbReport {
    w_buttons: u16,
    b_left_trigger: u8,
    b_right_trigger: u8,
    s_thumb_lx: i16,
    s_thumb_ly: i16,
    s_thumb_rx: i16,
    s_thumb_ry: i16,
}

type FnAlloc = unsafe extern "C" fn() -> *mut c_void;
type FnFree = unsafe extern "C" fn(*mut c_void);
type FnConnect = unsafe extern "C" fn(*mut c_void) -> u32;
type FnDisconnect = unsafe extern "C" fn(*mut c_void);
type FnTargetAlloc = unsafe extern "C" fn() -> *mut c_void;
type FnTargetAdd = unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32;
type FnTargetRemove = unsafe extern "C" fn(*mut c_void, *mut c_void) -> u32;
type FnX360Update = unsafe extern "C" fn(*mut c_void, *mut c_void, XusbReport) -> u32;
type FnX360NotificationCb = unsafe extern "C" fn(*mut c_void, *mut c_void, u8, u8, u8, *mut c_void);
type FnX360RegNotif =
    unsafe extern "C" fn(*mut c_void, *mut c_void, FnX360NotificationCb, *mut c_void) -> u32;
type FnX360UnregNotif = unsafe extern "C" fn(*mut c_void);

struct ModuleGuard(Option<HMODULE>);
impl Drop for ModuleGuard {
    fn drop(&mut self) {
        if let Some(m) = self.0.take() {
            let _ = unsafe { FreeLibrary(m) };
        }
    }
}

struct VigemFfi {
    module: HMODULE,
    client: *mut c_void,
    fn_disconnect: FnDisconnect,
    fn_free: FnFree,
    fn_target_x360_alloc: FnTargetAlloc,
    fn_target_add: FnTargetAdd,
    fn_target_remove: FnTargetRemove,
    fn_target_free: FnFree,
    fn_x360_update: FnX360Update,
    fn_x360_reg_notif: Option<FnX360RegNotif>,
    fn_x360_unreg_notif: Option<FnX360UnregNotif>,
    targets: [*mut c_void; 4],
}

unsafe impl Send for VigemFfi {}

struct RumbleUserdata {
    slot: u8,
    queue: Arc<Mutex<VecDeque<GamepadHapticsEvent>>>,
}

const MAX_QUEUED_HAPTICS: usize = 64;

unsafe extern "C" fn on_x360_rumble(
    _client: *mut c_void,
    _target: *mut c_void,
    large_motor: u8,
    small_motor: u8,
    _led_number: u8,
    userdata: *mut c_void,
) {
    if userdata.is_null() {
        return;
    }
    let ctx = unsafe { &*(userdata as *const RumbleUserdata) };
    if let Ok(mut q) = ctx.queue.lock() {
        while q.len() >= MAX_QUEUED_HAPTICS {
            q.pop_front();
        }
        q.push_back(GamepadHapticsEvent {
            slot: ctx.slot,
            low_freq_motor: u16::from(large_motor) * 257,
            high_freq_motor: u16::from(small_motor) * 257,
            left_trigger_motor: 0,
            right_trigger_motor: 0,
        });
    }
}

impl VigemFfi {
    fn try_load() -> Option<Self> {
        unsafe {
            let dll_name: Vec<u16> = "ViGEmClient.dll\0".encode_utf16().collect();
            let module = LoadLibraryW(PCWSTR(dll_name.as_ptr())).ok()?;
            let mut module_guard = ModuleGuard(Some(module));
            macro_rules! load_sym {
                ($name:expr, $ty:ty) => {{
                    let p = GetProcAddress(module, PCSTR(concat!($name, "\0").as_ptr()))?;
                    std::mem::transmute::<unsafe extern "system" fn() -> isize, $ty>(p)
                }};
            }
            let fn_alloc = load_sym!("vigem_alloc", FnAlloc);
            let fn_free = load_sym!("vigem_free", FnFree);
            let fn_connect = load_sym!("vigem_connect", FnConnect);
            let fn_disconnect = load_sym!("vigem_disconnect", FnDisconnect);
            let fn_target_x360_alloc = load_sym!("vigem_target_x360_alloc", FnTargetAlloc);
            let fn_target_add = load_sym!("vigem_target_add", FnTargetAdd);
            let fn_target_remove = load_sym!("vigem_target_remove", FnTargetRemove);
            let fn_target_free = load_sym!("vigem_target_free", FnFree);
            let fn_x360_update = load_sym!("vigem_target_x360_update", FnX360Update);
            let fn_x360_reg_notif = GetProcAddress(
                module,
                PCSTR(c"vigem_target_x360_register_notification".as_ptr().cast()),
            )
            .map(|p| {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, FnX360RegNotif>(p)
            });
            let fn_x360_unreg_notif = GetProcAddress(
                module,
                PCSTR(c"vigem_target_x360_unregister_notification".as_ptr().cast()),
            )
            .map(|p| {
                std::mem::transmute::<unsafe extern "system" fn() -> isize, FnX360UnregNotif>(p)
            });

            let client = fn_alloc();
            if client.is_null() {
                return None;
            }
            if fn_connect(client) != VIGEM_ERROR_NONE {
                fn_free(client);
                return None;
            }
            let module = module_guard.0.take().unwrap_or(module);
            info!("Dynamically loaded ViGEmClient.dll and connected to ViGEmBus driver");
            Some(Self {
                module,
                client,
                fn_disconnect,
                fn_free,
                fn_target_x360_alloc,
                fn_target_add,
                fn_target_remove,
                fn_target_free,
                fn_x360_update,
                fn_x360_reg_notif,
                fn_x360_unreg_notif,
                targets: [std::ptr::null_mut(); 4],
            })
        }
    }
}

impl Drop for VigemFfi {
    fn drop(&mut self) {
        unsafe {
            for target in &mut self.targets {
                if !target.is_null() {
                    if let Some(unreg) = self.fn_x360_unreg_notif {
                        unreg(*target);
                    }
                    let _ = (self.fn_target_remove)(self.client, *target);
                    (self.fn_target_free)(*target);
                    *target = std::ptr::null_mut();
                }
            }
            (self.fn_disconnect)(self.client);
            (self.fn_free)(self.client);
            let _ = FreeLibrary(self.module);
        }
    }
}

struct RumbleCtxPtr(*mut RumbleUserdata);
unsafe impl Send for RumbleCtxPtr {}

/// Windows ViGEmBus virtual gamepad injector using dynamic `ViGEmClient.dll` FFI
/// (up to 4 X360 controllers + real rumble haptics notifications).
pub struct WindowsVigemGamepadInjector {
    ffi: Mutex<Option<VigemFfi>>,
    driver_present: bool,
    haptics_queue: Arc<Mutex<VecDeque<GamepadHapticsEvent>>>,
    rumble_ctxs: Mutex<[Option<RumbleCtxPtr>; 4]>,
}

impl Drop for WindowsVigemGamepadInjector {
    fn drop(&mut self) {
        // Ensure ViGEm targets unregister callbacks BEFORE reclaiming raw `RumbleUserdata`.
        if let Ok(mut guard) = self.ffi.lock()
            && let Some(ffi) = guard.as_mut()
        {
            for target in &mut ffi.targets {
                if !target.is_null() {
                    if let Some(unreg) = ffi.fn_x360_unreg_notif {
                        unsafe { unreg(*target) };
                    }
                    unsafe {
                        let _ = (ffi.fn_target_remove)(ffi.client, *target);
                        (ffi.fn_target_free)(*target);
                    }
                    *target = std::ptr::null_mut();
                }
            }
        }
        if let Ok(mut ctxs) = self.rumble_ctxs.lock() {
            for ctx in &mut *ctxs {
                if let Some(RumbleCtxPtr(ptr)) = ctx.take() {
                    unsafe { drop(Box::from_raw(ptr)) };
                }
            }
        }
    }
}

impl Default for WindowsVigemGamepadInjector {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsVigemGamepadInjector {
    pub fn new() -> Self {
        let ffi = VigemFfi::try_load();
        let driver_present =
            ffi.is_some() || Path::new(r"C:\Windows\System32\drivers\ViGEmBus.sys").exists();
        Self {
            ffi: Mutex::new(ffi),
            driver_present,
            haptics_queue: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_QUEUED_HAPTICS))),
            rumble_ctxs: Mutex::new([None, None, None, None]),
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
        let idx = usize::from(slot);
        if idx >= 4 {
            return Err(HostError::Input("gamepad slot out of range (0..4)".into()));
        }
        let mut guard = self.ffi.lock().unwrap();
        let Some(ffi) = guard.as_mut() else {
            return Err(HostError::Unsupported(
                "ViGEmBus / ViGEmClient.dll not installed on this Windows host".into(),
            ));
        };
        if !ffi.targets[idx].is_null() {
            return Ok(());
        }
        unsafe {
            let target = (ffi.fn_target_x360_alloc)();
            if target.is_null() {
                return Err(HostError::Input("vigem_target_x360_alloc failed".into()));
            }
            let rc = (ffi.fn_target_add)(ffi.client, target);
            if rc != VIGEM_ERROR_NONE {
                (ffi.fn_target_free)(target);
                return Err(HostError::Input(format!(
                    "vigem_target_add failed: 0x{rc:08x}"
                )));
            }
            if let Some(reg_fn) = ffi.fn_x360_reg_notif {
                let raw = Box::into_raw(Box::new(RumbleUserdata {
                    slot,
                    queue: self.haptics_queue.clone(),
                }));
                let _ = reg_fn(ffi.client, target, on_x360_rumble, raw.cast::<c_void>());
                if let Some(RumbleCtxPtr(old)) =
                    self.rumble_ctxs.lock().unwrap()[idx].replace(RumbleCtxPtr(raw))
                {
                    drop(Box::from_raw(old));
                }
            }
            ffi.targets[idx] = target;
        }
        info!(slot, ?kind, "Attached ViGEmBus virtual X360 controller");
        Ok(())
    }

    fn detach(&self, slot: u8) -> Result<(), HostError> {
        let idx = usize::from(slot);
        if idx >= 4 {
            return Ok(());
        }
        let mut guard = self.ffi.lock().unwrap();
        if let Some(ffi) = guard.as_mut()
            && !ffi.targets[idx].is_null()
        {
            if let Some(unreg) = ffi.fn_x360_unreg_notif {
                unsafe { unreg(ffi.targets[idx]) };
            }
            unsafe {
                let _ = (ffi.fn_target_remove)(ffi.client, ffi.targets[idx]);
                (ffi.fn_target_free)(ffi.targets[idx]);
            }
            ffi.targets[idx] = std::ptr::null_mut();
            if let Some(RumbleCtxPtr(ptr)) = self.rumble_ctxs.lock().unwrap()[idx].take() {
                unsafe { drop(Box::from_raw(ptr)) };
            }
        }
        Ok(())
    }

    fn update_state(&self, slot: u8, state: &GamepadState) -> Result<(), HostError> {
        let idx = usize::from(slot);
        if idx >= 4 {
            return Ok(());
        }
        let guard = self.ffi.lock().unwrap();
        let Some(ffi) = guard.as_ref() else {
            return Ok(());
        };
        let target = ffi.targets[idx];
        if target.is_null() {
            return Ok(());
        }
        let report = XusbReport {
            w_buttons: gamepad_buttons_to_xusb(state.buttons),
            b_left_trigger: (state.left_trigger >> 8) as u8,
            b_right_trigger: (state.right_trigger >> 8) as u8,
            s_thumb_lx: state.left_stick_x,
            s_thumb_ly: state.left_stick_y,
            s_thumb_rx: state.right_stick_x,
            s_thumb_ry: state.right_stick_y,
        };
        let rc = unsafe { (ffi.fn_x360_update)(ffi.client, target, report) };
        if rc != VIGEM_ERROR_NONE {
            warn!(
                slot,
                rc = format_args!("0x{rc:08x}"),
                "vigem_target_x360_update failed"
            );
        }
        Ok(())
    }

    fn poll_haptics(&self) -> Vec<GamepadHapticsEvent> {
        std::mem::take(&mut *self.haptics_queue.lock().unwrap()).into()
    }
}
