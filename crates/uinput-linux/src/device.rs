//! Kernel `/dev/uinput` virtual keyboard, pointer, and `ABS_MT_*` multi-touch device shared by
//! Linux SDDM greeter mode and Android Tier 2 Root physical screen injection.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::Mutex;

use prismlink_host_core::{HostError, InputInjector};
use prismlink_media_common::MouseButton;
use tracing::{info, warn};

use crate::keymap::{ascii_to_evdev, hid_usage_to_evdev};
use crate::multitouch::{
    ABS_MAX, ABS_MT_POSITION_X, ABS_MT_POSITION_Y, ABS_MT_SLOT, ABS_MT_TRACKING_ID, BTN_TOUCH,
    DisplayRotation, EV_ABS, EV_KEY, MAX_MT_SLOTS, MultiTouchSlotTable, norm_to_uinput_abs,
};

const EV_SYN: u16 = 0x00;
const EV_REL: u16 = 0x02;
const SYN_REPORT: u16 = 0x00;

const REL_X: u16 = 0x00;
const REL_Y: u16 = 0x01;
const REL_HWHEEL: u16 = 0x06;
const REL_WHEEL: u16 = 0x08;
const REL_WHEEL_HI_RES: u16 = 0x0b;
const REL_HWHEEL_HI_RES: u16 = 0x0c;

const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;

const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const BTN_SIDE: u16 = 0x113;
const BTN_EXTRA: u16 = 0x114;

const KEY_LEFTSHIFT: u16 = 42;
const BUS_VIRTUAL: u16 = 0x06;

// Linux uinput ABI-stable ioctl numbers ('U' = 0x55)
const UI_DEV_CREATE: u64 = 0x5501;
const UI_DEV_DESTROY: u64 = 0x5502;
const UI_DEV_SETUP: u64 = 0x405c_5503;
const UI_ABS_SETUP: u64 = 0x401c_5504;
const UI_SET_EVBIT: u64 = 0x4004_5564;
const UI_SET_KEYBIT: u64 = 0x4004_5565;
const UI_SET_RELBIT: u64 = 0x4004_5566;
const UI_SET_ABSBIT: u64 = 0x4004_5567;
const UI_SET_PROPBIT: u64 = 0x4004_556e;
const INPUT_PROP_POINTER: libc::c_int = 0x00;
const INPUT_PROP_DIRECT: libc::c_int = 0x01;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

#[repr(C)]
struct UinputSetup {
    id: InputId,
    name: [u8; 80],
    ff_effects_max: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct InputAbsInfo {
    value: i32,
    minimum: i32,
    maximum: i32,
    fuzz: i32,
    flat: i32,
    resolution: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct UinputAbsSetup {
    code: u16,
    _pad: u16,
    absinfo: InputAbsInfo,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct InputEvent {
    tv_sec: libc::time_t,
    tv_usec: libc::suseconds_t,
    ev_type: u16,
    code: u16,
    value: i32,
}

pub fn mouse_button_to_evdev(btn: MouseButton) -> u16 {
    match btn {
        MouseButton::Left => BTN_LEFT,
        MouseButton::Right => BTN_RIGHT,
        MouseButton::Middle => BTN_MIDDLE,
        MouseButton::SideBack => BTN_SIDE,
        MouseButton::SideForward => BTN_EXTRA,
    }
}

/// Configuration for opening a shared `/dev/uinput` virtual input device.
#[derive(Debug, Clone)]
pub struct UinputDeviceOptions {
    pub device_name: String,
    pub enable_multitouch: bool,
    pub initial_rotation: DisplayRotation,
}

impl Default for UinputDeviceOptions {
    fn default() -> Self {
        Self {
            device_name: "PrismLink Virtual Greeter Input".into(),
            enable_multitouch: false,
            initial_rotation: DisplayRotation::Deg0,
        }
    }
}

impl UinputDeviceOptions {
    pub fn android_root_touch_kbm(rotation: DisplayRotation) -> Self {
        Self {
            device_name: "PrismLink Android Root Input".into(),
            enable_multitouch: true,
            initial_rotation: rotation,
        }
    }
}

struct UinputDevice {
    file: File,
    rotation: DisplayRotation,
    rel_acc_x: f32,
    rel_acc_y: f32,
    scroll_v120_acc_x: f32,
    scroll_v120_acc_y: f32,
    scroll_detent_acc_x: f32,
    scroll_detent_acc_y: f32,
    pressed_keys: HashSet<u16>,
    pressed_buttons: HashSet<u16>,
    mt_slots: MultiTouchSlotTable,
}

impl UinputDevice {
    fn create(opts: &UinputDeviceOptions) -> Result<Self, HostError> {
        let file = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open("/dev/uinput")
            .map_err(|e| HostError::Input(format!("failed to open /dev/uinput: {e}")))?;
        let fd = file.as_raw_fd();

        unsafe {
            for ev in [EV_SYN, EV_KEY, EV_REL, EV_ABS] {
                if libc::ioctl(fd, UI_SET_EVBIT as _, libc::c_int::from(ev)) < 0 {
                    return Err(HostError::Input(format!("UI_SET_EVBIT({ev}) failed")));
                }
            }
            let _ = libc::ioctl(
                fd,
                UI_SET_PROPBIT as _,
                if opts.enable_multitouch {
                    INPUT_PROP_DIRECT
                } else {
                    INPUT_PROP_POINTER
                },
            );

            for rel in [
                REL_X,
                REL_Y,
                REL_WHEEL,
                REL_HWHEEL,
                REL_WHEEL_HI_RES,
                REL_HWHEEL_HI_RES,
            ] {
                if libc::ioctl(fd, UI_SET_RELBIT as _, libc::c_int::from(rel)) < 0 {
                    return Err(HostError::Input(format!("UI_SET_RELBIT({rel}) failed")));
                }
            }

            let mut abs_axes: Vec<(u16, i32, i32)> = vec![(ABS_X, 0, ABS_MAX), (ABS_Y, 0, ABS_MAX)];
            if opts.enable_multitouch {
                abs_axes.push((ABS_MT_SLOT, 0, (MAX_MT_SLOTS - 1) as i32));
                abs_axes.push((ABS_MT_TRACKING_ID, 0, 65_535));
                abs_axes.push((ABS_MT_POSITION_X, 0, ABS_MAX));
                abs_axes.push((ABS_MT_POSITION_Y, 0, ABS_MAX));
            }
            for (abs, min_v, max_v) in abs_axes {
                if libc::ioctl(fd, UI_SET_ABSBIT as _, libc::c_int::from(abs)) < 0 {
                    return Err(HostError::Input(format!("UI_SET_ABSBIT({abs}) failed")));
                }
                let abs_setup = UinputAbsSetup {
                    code: abs,
                    _pad: 0,
                    absinfo: InputAbsInfo {
                        value: 0,
                        minimum: min_v,
                        maximum: max_v,
                        fuzz: 0,
                        flat: 0,
                        resolution: 1,
                    },
                };
                if libc::ioctl(fd, UI_ABS_SETUP as _, &abs_setup) < 0 {
                    return Err(HostError::Input(format!("UI_ABS_SETUP({abs}) failed")));
                }
            }

            for key in 1u16..=248u16 {
                let _ = libc::ioctl(fd, UI_SET_KEYBIT as _, libc::c_int::from(key));
            }
            for btn in [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE, BTN_SIDE, BTN_EXTRA] {
                if libc::ioctl(fd, UI_SET_KEYBIT as _, libc::c_int::from(btn)) < 0 {
                    return Err(HostError::Input(format!("UI_SET_KEYBIT({btn}) failed")));
                }
            }
            if opts.enable_multitouch {
                let _ = libc::ioctl(fd, UI_SET_KEYBIT as _, libc::c_int::from(BTN_TOUCH));
            }

            let mut name = [0u8; 80];
            let label = opts.device_name.as_bytes();
            let copy_len = label.len().min(79);
            name[..copy_len].copy_from_slice(&label[..copy_len]);
            let setup = UinputSetup {
                id: InputId {
                    bustype: BUS_VIRTUAL,
                    vendor: 0x1D6B,
                    product: if opts.enable_multitouch {
                        0x504D
                    } else {
                        0x504C
                    },
                    version: 2,
                },
                name,
                ff_effects_max: 0,
            };
            if libc::ioctl(fd, UI_DEV_SETUP as _, &setup) < 0 {
                return Err(HostError::Input("UI_DEV_SETUP failed".into()));
            }
            if libc::ioctl(fd, UI_DEV_CREATE as _) < 0 {
                return Err(HostError::Input("UI_DEV_CREATE failed".into()));
            }
        }

        info!(
            device = %opts.device_name,
            multitouch = opts.enable_multitouch,
            "Created shared /dev/uinput virtual input device"
        );
        Ok(Self {
            file,
            rotation: opts.initial_rotation,
            rel_acc_x: 0.0,
            rel_acc_y: 0.0,
            scroll_v120_acc_x: 0.0,
            scroll_v120_acc_y: 0.0,
            scroll_detent_acc_x: 0.0,
            scroll_detent_acc_y: 0.0,
            pressed_keys: HashSet::new(),
            pressed_buttons: HashSet::new(),
            mt_slots: MultiTouchSlotTable::new(),
        })
    }

    fn emit_batch(&mut self, events: &[(u16, u16, i32)]) -> Result<(), HostError> {
        if events.is_empty() {
            return Ok(());
        }
        let mut buf = Vec::with_capacity((events.len() + 1) * std::mem::size_of::<InputEvent>());
        for &(ev_type, code, value) in events {
            let ev = InputEvent {
                tv_sec: 0,
                tv_usec: 0,
                ev_type,
                code,
                value,
            };
            let bytes = unsafe {
                std::slice::from_raw_parts(
                    (&ev as *const InputEvent).cast::<u8>(),
                    std::mem::size_of::<InputEvent>(),
                )
            };
            buf.extend_from_slice(bytes);
        }
        let syn = InputEvent {
            tv_sec: 0,
            tv_usec: 0,
            ev_type: EV_SYN,
            code: SYN_REPORT,
            value: 0,
        };
        let syn_bytes = unsafe {
            std::slice::from_raw_parts(
                (&syn as *const InputEvent).cast::<u8>(),
                std::mem::size_of::<InputEvent>(),
            )
        };
        buf.extend_from_slice(syn_bytes);
        self.file
            .write_all(&buf)
            .map_err(|e| HostError::Input(format!("uinput write failed: {e}")))
    }
}

impl Drop for UinputDevice {
    fn drop(&mut self) {
        let fd = self.file.as_raw_fd();
        unsafe {
            let _ = libc::ioctl(fd, UI_DEV_DESTROY as _);
        }
    }
}

/// Thread-safe `/dev/uinput` keyboard, pointer, and optional `ABS_MT_*` multi-touch injector.
pub struct UinputKbmInjector {
    dev: Mutex<UinputDevice>,
}

impl UinputKbmInjector {
    pub fn new() -> Result<Self, HostError> {
        Self::with_options(&UinputDeviceOptions::default())
    }

    pub fn with_options(opts: &UinputDeviceOptions) -> Result<Self, HostError> {
        Ok(Self {
            dev: Mutex::new(UinputDevice::create(opts)?),
        })
    }

    pub fn set_rotation(&self, rotation: DisplayRotation) {
        self.dev.lock().unwrap().rotation = rotation;
    }

    pub fn touch_down(&self, pointer_id: u32, norm_x: f32, norm_y: f32) -> Result<(), HostError> {
        let mut dev = self.dev.lock().unwrap();
        let rot = dev.rotation;
        let evs = dev.mt_slots.touch_down(pointer_id, norm_x, norm_y, rot);
        dev.emit_batch(&evs)
    }

    pub fn touch_move(&self, pointer_id: u32, norm_x: f32, norm_y: f32) -> Result<(), HostError> {
        let mut dev = self.dev.lock().unwrap();
        let rot = dev.rotation;
        let evs = dev.mt_slots.touch_move(pointer_id, norm_x, norm_y, rot);
        dev.emit_batch(&evs)
    }

    pub fn touch_up(&self, pointer_id: u32) -> Result<(), HostError> {
        let mut dev = self.dev.lock().unwrap();
        let evs = dev.mt_slots.touch_up(pointer_id);
        dev.emit_batch(&evs)
    }

    pub fn release_all_touches(&self) -> Result<(), HostError> {
        let mut dev = self.dev.lock().unwrap();
        let evs = dev.mt_slots.release_all();
        dev.emit_batch(&evs)
    }
}

impl InputInjector for UinputKbmInjector {
    fn move_mouse_relative(&self, dx: f32, dy: f32) -> Result<(), HostError> {
        if !dx.is_finite() || !dy.is_finite() {
            return Ok(());
        }
        let mut dev = self.dev.lock().unwrap();
        let (rdx, rdy) = dev
            .rotation
            .transform_rel_delta(dx.clamp(-32_767.0, 32_767.0), dy.clamp(-32_767.0, 32_767.0));
        dev.rel_acc_x += rdx;
        dev.rel_acc_y += rdy;
        if !dev.rel_acc_x.is_finite() {
            dev.rel_acc_x = 0.0;
        }
        if !dev.rel_acc_y.is_finite() {
            dev.rel_acc_y = 0.0;
        }
        let ix = (dev.rel_acc_x.trunc() as i32).clamp(-32_767, 32_767);
        let iy = (dev.rel_acc_y.trunc() as i32).clamp(-32_767, 32_767);
        dev.rel_acc_x -= ix as f32;
        dev.rel_acc_y -= iy as f32;
        if ix == 0 && iy == 0 {
            return Ok(());
        }
        let mut evs = Vec::with_capacity(2);
        if ix != 0 {
            evs.push((EV_REL, REL_X, ix));
        }
        if iy != 0 {
            evs.push((EV_REL, REL_Y, iy));
        }
        dev.emit_batch(&evs)
    }

    fn move_mouse_absolute(
        &self,
        norm_x: f32,
        norm_y: f32,
        _display_id: u32,
    ) -> Result<(), HostError> {
        let mut dev = self.dev.lock().unwrap();
        let (tx, ty) = dev.rotation.transform_norm(norm_x, norm_y);
        let ax = norm_to_uinput_abs(tx);
        let ay = norm_to_uinput_abs(ty);
        dev.emit_batch(&[(EV_ABS, ABS_X, ax), (EV_ABS, ABS_Y, ay)])
    }

    fn mouse_button(&self, button: MouseButton, pressed: bool) -> Result<(), HostError> {
        let code = mouse_button_to_evdev(button);
        let mut dev = self.dev.lock().unwrap();
        if pressed {
            dev.pressed_buttons.insert(code);
        } else {
            dev.pressed_buttons.remove(&code);
        }
        dev.emit_batch(&[(EV_KEY, code, i32::from(pressed))])
    }

    fn mouse_scroll(&self, delta_x: f32, delta_y: f32) -> Result<(), HostError> {
        if !delta_x.is_finite() || !delta_y.is_finite() {
            return Ok(());
        }
        let mut dev = self.dev.lock().unwrap();
        let dx_clamped = delta_x.clamp(-20.0, 20.0);
        let dy_clamped = delta_y.clamp(-20.0, 20.0);
        dev.scroll_v120_acc_x += dx_clamped * 120.0;
        dev.scroll_v120_acc_y += dy_clamped * 120.0;
        if !dev.scroll_v120_acc_x.is_finite() {
            dev.scroll_v120_acc_x = 0.0;
        }
        if !dev.scroll_v120_acc_y.is_finite() {
            dev.scroll_v120_acc_y = 0.0;
        }
        let hi_x = (dev.scroll_v120_acc_x.trunc() as i32).clamp(-2400, 2400);
        let hi_y = (dev.scroll_v120_acc_y.trunc() as i32).clamp(-2400, 2400);
        dev.scroll_v120_acc_x -= hi_x as f32;
        dev.scroll_v120_acc_y -= hi_y as f32;

        dev.scroll_detent_acc_x += dx_clamped;
        dev.scroll_detent_acc_y += dy_clamped;
        let det_x = (dev.scroll_detent_acc_x.trunc() as i32).clamp(-20, 20);
        let det_y = (dev.scroll_detent_acc_y.trunc() as i32).clamp(-20, 20);
        dev.scroll_detent_acc_x -= det_x as f32;
        dev.scroll_detent_acc_y -= det_y as f32;

        let mut evs = Vec::with_capacity(4);
        if hi_y != 0 {
            evs.push((EV_REL, REL_WHEEL_HI_RES, hi_y));
        }
        if det_y != 0 {
            evs.push((EV_REL, REL_WHEEL, det_y));
        }
        if hi_x != 0 {
            evs.push((EV_REL, REL_HWHEEL_HI_RES, hi_x));
        }
        if det_x != 0 {
            evs.push((EV_REL, REL_HWHEEL, det_x));
        }
        dev.emit_batch(&evs)
    }

    fn key_event(&self, hid_usage: u16, pressed: bool) -> Result<(), HostError> {
        let Some(evdev_code) = hid_usage_to_evdev(hid_usage) else {
            return Ok(());
        };
        if evdev_code > u32::from(u16::MAX) {
            return Ok(());
        }
        let code = evdev_code as u16;
        let mut dev = self.dev.lock().unwrap();
        if pressed {
            dev.pressed_keys.insert(code);
        } else {
            dev.pressed_keys.remove(&code);
        }
        dev.emit_batch(&[(EV_KEY, code, i32::from(pressed))])
    }

    fn release_all_keys(&self) -> Result<(), HostError> {
        let mut dev = self.dev.lock().unwrap();
        if dev.pressed_keys.is_empty() {
            return Ok(());
        }
        let evs: Vec<(u16, u16, i32)> = dev
            .pressed_keys
            .drain()
            .map(|code| (EV_KEY, code, 0))
            .collect();
        dev.emit_batch(&evs)
    }

    fn release_all_mouse_buttons(&self) -> Result<(), HostError> {
        let mut dev = self.dev.lock().unwrap();
        let mut evs: Vec<(u16, u16, i32)> = dev
            .pressed_buttons
            .drain()
            .map(|code| (EV_KEY, code, 0))
            .collect();
        evs.extend(dev.mt_slots.release_all());
        dev.emit_batch(&evs)
    }

    fn inject_utf8_text(&self, text: &str) -> Result<(), HostError> {
        let mut dev = self.dev.lock().unwrap();
        let mut skipped = 0usize;
        for ch in text.chars().take(256) {
            if let Some((code, shift)) = ascii_to_evdev(ch) {
                if shift {
                    dev.emit_batch(&[(EV_KEY, KEY_LEFTSHIFT, 1)])?;
                }
                let res = dev
                    .emit_batch(&[(EV_KEY, code as u16, 1)])
                    .and_then(|_| dev.emit_batch(&[(EV_KEY, code as u16, 0)]));
                if shift {
                    let rel_res = dev.emit_batch(&[(EV_KEY, KEY_LEFTSHIFT, 0)]);
                    res?;
                    rel_res?;
                } else {
                    res?;
                }
            } else {
                skipped += 1;
            }
        }
        if skipped > 0 {
            warn!(
                skipped,
                "uinput injector only types ASCII characters directly"
            );
        }
        Ok(())
    }
}
