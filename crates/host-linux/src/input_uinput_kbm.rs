//! Linux `/dev/uinput` virtual keyboard + relative/absolute mouse injector for SDDM greeter mode.
//!
//! Used exclusively by `prismlink-host --system-greeter` when no Wayland compositor EIS portal
//! exists yet (pre-login SDDM greeter / lock screen). Reuses `input_eis::hid_usage_to_evdev` and
//! `input_eis::ascii_to_evdev` for 100% keycode parity.

use std::collections::HashSet;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::Mutex;

use prismlink_host_core::{HostError, InputInjector};
use prismlink_media_common::MouseButton;
use tracing::{info, warn};

use crate::input_eis::{ascii_to_evdev, hid_usage_to_evdev};

const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_REL: u16 = 0x02;
const EV_ABS: u16 = 0x03;
const SYN_REPORT: u16 = 0x00;

const REL_X: u16 = 0x00;
const REL_Y: u16 = 0x01;
const REL_HWHEEL: u16 = 0x06;
const REL_WHEEL: u16 = 0x08;

const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_MAX: i32 = 65_535;

const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const BTN_SIDE: u16 = 0x113;
const BTN_EXTRA: u16 = 0x114;

const KEY_LEFTSHIFT: u16 = 42;
const BUS_VIRTUAL: u16 = 0x06;

// Linux uinput ABI-stable ioctl numbers ('U' = 0x55)
const UI_DEV_CREATE: libc::c_ulong = 0x5501;
const UI_DEV_DESTROY: libc::c_ulong = 0x5502;
const UI_DEV_SETUP: libc::c_ulong = 0x405c_5503;
const UI_ABS_SETUP: libc::c_ulong = 0x401c_5504;
const UI_SET_EVBIT: libc::c_ulong = 0x4004_5564;
const UI_SET_KEYBIT: libc::c_ulong = 0x4004_5565;
const UI_SET_RELBIT: libc::c_ulong = 0x4004_5566;
const UI_SET_ABSBIT: libc::c_ulong = 0x4004_5567;
const UI_SET_PROPBIT: libc::c_ulong = 0x4004_556e;
const INPUT_PROP_POINTER: libc::c_int = 0x00;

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

fn mouse_button_to_evdev(btn: MouseButton) -> u16 {
    match btn {
        MouseButton::Left => BTN_LEFT,
        MouseButton::Right => BTN_RIGHT,
        MouseButton::Middle => BTN_MIDDLE,
        MouseButton::SideBack => BTN_SIDE,
        MouseButton::SideForward => BTN_EXTRA,
    }
}

pub(crate) fn norm_to_uinput_abs(norm: f32) -> i32 {
    if !norm.is_finite() {
        return 0;
    }
    (norm.clamp(0.0, 1.0) * (ABS_MAX as f32)).round() as i32
}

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

struct UinputDevice {
    file: File,
    rel_acc_x: f32,
    rel_acc_y: f32,
    scroll_v120_acc_x: f32,
    scroll_v120_acc_y: f32,
    scroll_detent_acc_x: f32,
    scroll_detent_acc_y: f32,
    pressed_keys: HashSet<u16>,
    pressed_buttons: HashSet<u16>,
}

impl UinputDevice {
    fn create() -> Result<Self, HostError> {
        let file = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open("/dev/uinput")
            .map_err(|e| {
                HostError::Input(format!(
                    "failed to open /dev/uinput for SDDM greeter input: {e}"
                ))
            })?;
        let fd = file.as_raw_fd();

        unsafe {
            for ev in [EV_SYN, EV_KEY, EV_REL, EV_ABS] {
                if libc::ioctl(fd, UI_SET_EVBIT as _, libc::c_int::from(ev)) < 0 {
                    return Err(HostError::Input(format!("UI_SET_EVBIT({ev}) failed")));
                }
            }
            let _ = libc::ioctl(fd, UI_SET_PROPBIT as _, INPUT_PROP_POINTER);

            const REL_WHEEL_HI_RES: u16 = 0x0b;
            const REL_HWHEEL_HI_RES: u16 = 0x0c;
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

            for abs in [ABS_X, ABS_Y] {
                if libc::ioctl(fd, UI_SET_ABSBIT as _, libc::c_int::from(abs)) < 0 {
                    return Err(HostError::Input(format!("UI_SET_ABSBIT({abs}) failed")));
                }
                let abs_setup = UinputAbsSetup {
                    code: abs,
                    _pad: 0,
                    absinfo: InputAbsInfo {
                        value: 0,
                        minimum: 0,
                        maximum: ABS_MAX,
                        fuzz: 0,
                        flat: 0,
                        resolution: 1,
                    },
                };
                if libc::ioctl(fd, UI_ABS_SETUP as _, &abs_setup) < 0 {
                    return Err(HostError::Input(format!("UI_ABS_SETUP({abs}) failed")));
                }
            }

            // Enable full standard keyboard scancode range (1..=248) + mouse buttons
            for key in 1u16..=248u16 {
                let _ = libc::ioctl(fd, UI_SET_KEYBIT as _, libc::c_int::from(key));
            }
            for btn in [BTN_LEFT, BTN_RIGHT, BTN_MIDDLE, BTN_SIDE, BTN_EXTRA] {
                if libc::ioctl(fd, UI_SET_KEYBIT as _, libc::c_int::from(btn)) < 0 {
                    return Err(HostError::Input(format!("UI_SET_KEYBIT({btn}) failed")));
                }
            }

            let mut name = [0u8; 80];
            let label = b"PrismLink Virtual Greeter Input";
            name[..label.len()].copy_from_slice(label);
            let setup = UinputSetup {
                id: InputId {
                    bustype: BUS_VIRTUAL,
                    vendor: 0x1D6B,
                    product: 0x504C,
                    version: 1,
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

        info!("Created /dev/uinput virtual keyboard + pointer for SDDM greeter");
        Ok(Self {
            file,
            rel_acc_x: 0.0,
            rel_acc_y: 0.0,
            scroll_v120_acc_x: 0.0,
            scroll_v120_acc_y: 0.0,
            scroll_detent_acc_x: 0.0,
            scroll_detent_acc_y: 0.0,
            pressed_keys: HashSet::new(),
            pressed_buttons: HashSet::new(),
        })
    }

    fn emit_batch(&mut self, events: &[(u16, u16, i32)]) -> Result<(), HostError> {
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

/// Thread-safe `/dev/uinput` keyboard & mouse injector implementing `InputInjector`.
pub struct UinputKbmInjector {
    dev: Mutex<UinputDevice>,
}

impl UinputKbmInjector {
    pub fn new() -> Result<Self, HostError> {
        Ok(Self {
            dev: Mutex::new(UinputDevice::create()?),
        })
    }
}

impl InputInjector for UinputKbmInjector {
    fn move_mouse_relative(&self, dx: f32, dy: f32) -> Result<(), HostError> {
        if !dx.is_finite() || !dy.is_finite() {
            return Ok(());
        }
        let mut dev = self.dev.lock().unwrap();
        dev.rel_acc_x += dx;
        dev.rel_acc_y += dy;
        let ix = dev.rel_acc_x.trunc() as i32;
        let iy = dev.rel_acc_y.trunc() as i32;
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
        let ax = norm_to_uinput_abs(norm_x);
        let ay = norm_to_uinput_abs(norm_y);
        let mut dev = self.dev.lock().unwrap();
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
        const REL_WHEEL_HI_RES: u16 = 0x0b;
        const REL_HWHEEL_HI_RES: u16 = 0x0c;
        if !delta_x.is_finite() || !delta_y.is_finite() {
            return Ok(());
        }
        let mut dev = self.dev.lock().unwrap();
        dev.scroll_v120_acc_x += delta_x * 120.0;
        dev.scroll_v120_acc_y += delta_y * 120.0;
        let hi_x = (dev.scroll_v120_acc_x.trunc() as i32).clamp(-2400, 2400);
        let hi_y = (dev.scroll_v120_acc_y.trunc() as i32).clamp(-2400, 2400);
        dev.scroll_v120_acc_x -= hi_x as f32;
        dev.scroll_v120_acc_y -= hi_y as f32;

        dev.scroll_detent_acc_x += delta_x;
        dev.scroll_detent_acc_y += delta_y;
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
        if evs.is_empty() {
            return Ok(());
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
        if dev.pressed_buttons.is_empty() {
            return Ok(());
        }
        let evs: Vec<(u16, u16, i32)> = dev
            .pressed_buttons
            .drain()
            .map(|code| (EV_KEY, code, 0))
            .collect();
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
                dev.emit_batch(&[(EV_KEY, code as u16, 1)])?;
                dev.emit_batch(&[(EV_KEY, code as u16, 0)])?;
                if shift {
                    dev.emit_batch(&[(EV_KEY, KEY_LEFTSHIFT, 0)])?;
                }
            } else {
                skipped += 1;
            }
        }
        if skipped > 0 {
            warn!(
                skipped,
                "uinput greeter injector only types ASCII characters directly"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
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
        assert_eq!(mouse_button_to_evdev(MouseButton::Left), BTN_LEFT);
        assert_eq!(mouse_button_to_evdev(MouseButton::Right), BTN_RIGHT);
        assert_eq!(mouse_button_to_evdev(MouseButton::SideForward), BTN_EXTRA);
        assert_eq!(quantize_scroll_ticks(0.0), 0);
        assert_eq!(quantize_scroll_ticks(0.25), 1);
        assert_eq!(quantize_scroll_ticks(-0.25), -1);
        assert_eq!(quantize_scroll_ticks(99.0), 20);
        assert_eq!(quantize_scroll_ticks(-99.0), -20);
    }
}
