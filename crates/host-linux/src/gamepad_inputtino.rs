use std::collections::VecDeque;
use std::fs::{File, OpenOptions};

const MAX_HAPTICS_QUEUE: usize = 64;

fn push_bounded_haptics(q: &Mutex<VecDeque<GamepadHapticsEvent>>, ev: GamepadHapticsEvent) {
    let mut guard = q.lock().unwrap();
    if guard.len() >= MAX_HAPTICS_QUEUE {
        guard.pop_front();
    }
    guard.push_back(ev);
}
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use prismlink_host_core::{GamepadInjector, HostError};
use prismlink_media_common::{GamepadHapticsEvent, GamepadKind, GamepadState};
use tracing::{debug, info, warn};

// Linux kernel input / uinput / uhid constants (strictly ABI-stable across Linux 5.x–7.x x86_64/arm64)
const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_ABS: u16 = 0x03;
const EV_FF: u16 = 0x15;
const EV_UINPUT: u16 = 0x0101;
const SYN_REPORT: u16 = 0x00;

const UI_FF_UPLOAD: u16 = 1;
const UI_FF_ERASE: u16 = 2;
const FF_RUMBLE: u16 = 0x50;

const BTN_SOUTH: u16 = 0x130;
const BTN_EAST: u16 = 0x131;
const BTN_NORTH: u16 = 0x133;
const BTN_WEST: u16 = 0x134;
const BTN_TL: u16 = 0x136;
const BTN_TR: u16 = 0x137;
const BTN_SELECT: u16 = 0x13a;
const BTN_START: u16 = 0x13b;
const BTN_MODE: u16 = 0x13c;
const BTN_THUMBL: u16 = 0x13d;
const BTN_THUMBR: u16 = 0x13e;

const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_Z: u16 = 0x02;
const ABS_RX: u16 = 0x03;
const ABS_RY: u16 = 0x04;
const ABS_RZ: u16 = 0x05;
const ABS_HAT0X: u16 = 0x10;
const ABS_HAT0Y: u16 = 0x11;

const BUS_USB: u16 = 0x03;

// ioctl request numbers for Linux uinput ('U' = 0x55)
const UI_DEV_CREATE: libc::c_ulong = 0x5501;
const UI_DEV_DESTROY: libc::c_ulong = 0x5502;
const UI_DEV_SETUP: libc::c_ulong = 0x405c_5503; // _IOW('U', 3, struct uinput_setup [92B])
const UI_ABS_SETUP: libc::c_ulong = 0x401c_5504; // _IOW('U', 4, struct uinput_abs_setup [28B])
const UI_SET_EVBIT: libc::c_ulong = 0x4004_5564;
const UI_SET_KEYBIT: libc::c_ulong = 0x4004_5565;
const UI_SET_ABSBIT: libc::c_ulong = 0x4004_5567;
const UI_SET_FFBIT: libc::c_ulong = 0x4004_556b;
const UI_BEGIN_FF_UPLOAD: libc::c_ulong = 0xc068_55c8;
const UI_END_FF_UPLOAD: libc::c_ulong = 0x4068_55c9;
const UI_BEGIN_FF_ERASE: libc::c_ulong = 0xc00c_55ca;
const UI_END_FF_ERASE: libc::c_ulong = 0x400c_55cb;

// UHID constants (<linux/uhid.h>)
const UHID_DESTROY: u32 = 1;
const UHID_OUTPUT: u32 = 6;
const UHID_CREATE2: u32 = 11;
const UHID_INPUT2: u32 = 12;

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
struct UinputAbsSetup {
    code: u16,
    _pad: u16,
    absinfo: InputAbsInfo,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct InputEvent {
    tv_sec: libc::c_long,
    tv_usec: libc::c_long,
    ev_type: u16,
    code: u16,
    value: i32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct FfRumbleEffect {
    strong_magnitude: u16,
    weak_magnitude: u16,
}

#[repr(C, align(8))]
#[derive(Clone, Copy)]
struct FfEffect {
    eff_type: u16,
    id: i16,
    direction: u16,
    trigger_button: u16,
    trigger_interval: u16,
    replay_length: u16,
    replay_delay: u16,
    /// Padding aligning `union u` to 8 bytes (offset 16), matching kernel `struct ff_effect` (48B).
    _pad: u16,
    rumble: FfRumbleEffect,
    _union_pad: [u8; 28],
}

#[repr(C, align(8))]
struct UinputFfUpload {
    request_id: u32,
    retval: i32,
    effect: FfEffect,
    old: FfEffect,
}

const _: () = assert!(std::mem::size_of::<FfEffect>() == 48);
const _: () = assert!(std::mem::size_of::<UinputFfUpload>() == 0x68);

#[repr(C)]
struct UinputFfErase {
    request_id: u32,
    retval: i32,
    effect_id: u32,
}

/// Compact USB HID report descriptor for DualSense-class gamepad + vendor 6-axis IMU (gyro + accel)
/// + 4-byte output report carrying `[low_freq, high_freq, left_trigger, right_trigger]`.
const UHID_DUALSENSE_RDESC: &[u8] = &[
    0x05, 0x01, // Usage Page (Generic Desktop)
    0x09, 0x05, // Usage (Game Pad)
    0xA1, 0x01, // Collection (Application)
    // 16 Buttons (2 bytes)
    0x05, 0x09, //   Usage Page (Button)
    0x19, 0x01, //   Usage Minimum (1)
    0x29, 0x10, //   Usage Maximum (16)
    0x15, 0x00, //   Logical Minimum (0)
    0x25, 0x01, //   Logical Maximum (1)
    0x75, 0x01, //   Report Size (1)
    0x95, 0x10, //   Report Count (16)
    0x81, 0x02, //   Input (Data,Var,Abs)
    // 4 Axes: LX, LY, RX, RY (4 * i16 = 8 bytes)
    0x05, 0x01, //   Usage Page (Generic Desktop)
    0x09, 0x30, //   Usage (X)
    0x09, 0x31, //   Usage (Y)
    0x09, 0x32, //   Usage (Z)
    0x09, 0x35, //   Usage (Rz)
    0x16, 0x00, 0x80, // Logical Minimum (-32768)
    0x26, 0xFF, 0x7F, // Logical Maximum (32767)
    0x75, 0x10, //   Report Size (16)
    0x95, 0x04, //   Report Count (4)
    0x81, 0x02, //   Input (Data,Var,Abs)
    // 2 Triggers: LT, RT (2 * u16 = 4 bytes)
    0x09, 0x33, //   Usage (Rx)
    0x09, 0x34, //   Usage (Ry)
    0x15, 0x00, //   Logical Minimum (0)
    0x27, 0xFF, 0xFF, 0x00, 0x00, // Logical Maximum (65535)
    0x75, 0x10, //   Report Size (16)
    0x95, 0x02, //   Report Count (2)
    0x81, 0x02, //   Input (Data,Var,Abs)
    // 6-Axis IMU (gyro xyz + accel xyz: 6 * i16 = 12 bytes, Vendor Defined)
    0x06, 0x00, 0xFF, // Usage Page (Vendor Defined 0xFF00)
    0x09, 0x20, //   Usage (0x20)
    0x16, 0x00, 0x80, // Logical Minimum (-32768)
    0x26, 0xFF, 0x7F, // Logical Maximum (32767)
    0x75, 0x10, //   Report Size (16)
    0x95, 0x06, //   Report Count (6)
    0x81, 0x02, //   Input (Data,Var,Abs)
    // Output Report: 4 bytes rumble + triggers `[low, high, lt, rt]`
    0x09, 0x21, //   Usage (0x21)
    0x15, 0x00, //   Logical Minimum (0)
    0x26, 0xFF, 0x00, // Logical Maximum (255)
    0x75, 0x08, //   Report Size (8)
    0x95, 0x04, //   Report Count (4)
    0x91, 0x02, //   Output (Data,Var,Abs)
    0xC0, // End Collection
];

enum VirtualPadDevice {
    Uinput {
        file: File,
        stop: Arc<std::sync::atomic::AtomicBool>,
        ff_thread: Option<JoinHandle<()>>,
    },
    Uhid {
        file: File,
        stop: Arc<std::sync::atomic::AtomicBool>,
        out_thread: Option<JoinHandle<()>>,
    },
}

impl VirtualPadDevice {
    fn create_uinput(
        slot: u8,
        haptics_queue: Arc<Mutex<VecDeque<GamepadHapticsEvent>>>,
    ) -> Result<Self, HostError> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open("/dev/uinput")
            .map_err(|e| HostError::Input(format!("failed to open /dev/uinput: {e}")))?;
        let fd = file.as_raw_fd();

        unsafe {
            let set_ev = |bit: u16| libc::ioctl(fd, UI_SET_EVBIT, libc::c_int::from(bit));
            let set_key = |bit: u16| libc::ioctl(fd, UI_SET_KEYBIT, libc::c_int::from(bit));
            let set_abs = |bit: u16| libc::ioctl(fd, UI_SET_ABSBIT, libc::c_int::from(bit));
            let set_ff = |bit: u16| libc::ioctl(fd, UI_SET_FFBIT, libc::c_int::from(bit));

            for ev in [EV_KEY, EV_ABS, EV_FF] {
                if set_ev(ev) < 0 {
                    return Err(HostError::Input(format!("UI_SET_EVBIT({ev}) failed")));
                }
            }
            for btn in [
                BTN_SOUTH, BTN_EAST, BTN_NORTH, BTN_WEST, BTN_TL, BTN_TR, BTN_SELECT, BTN_START,
                BTN_MODE, BTN_THUMBL, BTN_THUMBR,
            ] {
                let _ = set_key(btn);
            }
            let _ = set_ff(FF_RUMBLE);

            let axes: &[(u16, i32, i32)] = &[
                (ABS_X, -32768, 32767),
                (ABS_Y, -32768, 32767),
                (ABS_RX, -32768, 32767),
                (ABS_RY, -32768, 32767),
                (ABS_Z, 0, 255),
                (ABS_RZ, 0, 255),
                (ABS_HAT0X, -1, 1),
                (ABS_HAT0Y, -1, 1),
            ];
            for &(code, min, max) in axes {
                let _ = set_abs(code);
                let abs = UinputAbsSetup {
                    code,
                    _pad: 0,
                    absinfo: InputAbsInfo {
                        value: 0,
                        minimum: min,
                        maximum: max,
                        fuzz: 0,
                        flat: 0,
                        resolution: 0,
                    },
                };
                let _ = libc::ioctl(fd, UI_ABS_SETUP, &abs);
            }

            let mut setup = UinputSetup {
                id: InputId {
                    bustype: BUS_USB,
                    vendor: 0x045e, // Microsoft X-Box 360 compatible
                    product: 0x028e,
                    version: 0x0110,
                },
                name: [0; 80],
                ff_effects_max: 16,
            };
            let label = format!("PrismLink Virtual Gamepad #{}", slot + 1);
            let bytes = label.as_bytes();
            let copy_len = bytes.len().min(79);
            setup.name[..copy_len].copy_from_slice(&bytes[..copy_len]);

            if libc::ioctl(fd, UI_DEV_SETUP, &setup) < 0 {
                return Err(HostError::Input("UI_DEV_SETUP failed".into()));
            }
            if libc::ioctl(fd, UI_DEV_CREATE) < 0 {
                return Err(HostError::Input("UI_DEV_CREATE failed".into()));
            }
        }

        // Background listener for EV_UINPUT FF_RUMBLE upload/play events -> GamepadHapticsEvent
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_bg = stop.clone();
        let mut reader = file
            .try_clone()
            .map_err(|e| HostError::Input(format!("uinput fd clone failed: {e}")))?;
        let ff_thread = thread::Builder::new()
            .name(format!("prismlink-uinput-ff-{slot}"))
            .spawn(move || {
                let mut effects: [(u16, u16); 16] = [(0, 0); 16];
                let mut raw = [0u8; std::mem::size_of::<InputEvent>()];
                while !stop_bg.load(std::sync::atomic::Ordering::Acquire) {
                    match reader.read(&mut raw) {
                        Ok(n) if n == raw.len() => {
                            let ev: InputEvent =
                                unsafe { std::ptr::read_unaligned(raw.as_ptr().cast()) };
                            if ev.ev_type == EV_UINPUT && ev.code == UI_FF_UPLOAD {
                                let mut up: UinputFfUpload = unsafe { std::mem::zeroed() };
                                up.request_id = ev.value as u32;
                                unsafe {
                                    if libc::ioctl(reader.as_raw_fd(), UI_BEGIN_FF_UPLOAD, &mut up)
                                        == 0
                                    {
                                        let id = (up.effect.id as usize) % 16;
                                        if up.effect.eff_type == FF_RUMBLE {
                                            effects[id] = (
                                                up.effect.rumble.strong_magnitude,
                                                up.effect.rumble.weak_magnitude,
                                            );
                                        }
                                        up.retval = 0;
                                        let _ = libc::ioctl(
                                            reader.as_raw_fd(),
                                            UI_END_FF_UPLOAD,
                                            &mut up,
                                        );
                                    }
                                }
                            } else if ev.ev_type == EV_UINPUT && ev.code == UI_FF_ERASE {
                                let mut er = UinputFfErase {
                                    request_id: ev.value as u32,
                                    retval: 0,
                                    effect_id: 0,
                                };
                                unsafe {
                                    if libc::ioctl(reader.as_raw_fd(), UI_BEGIN_FF_ERASE, &mut er)
                                        == 0
                                    {
                                        effects[(er.effect_id as usize) % 16] = (0, 0);
                                        er.retval = 0;
                                        let _ = libc::ioctl(
                                            reader.as_raw_fd(),
                                            UI_END_FF_ERASE,
                                            &mut er,
                                        );
                                    }
                                }
                            } else if ev.ev_type == EV_FF {
                                let id = (ev.code as usize) % 16;
                                let (low, high) = if ev.value > 0 { effects[id] } else { (0, 0) };
                                push_bounded_haptics(
                                    &haptics_queue,
                                    GamepadHapticsEvent {
                                        slot,
                                        low_freq_motor: low,
                                        high_freq_motor: high,
                                        left_trigger_motor: 0,
                                        right_trigger_motor: 0,
                                    },
                                );
                            }
                        }
                        _ => thread::sleep(Duration::from_millis(8)),
                    }
                }
            })
            .ok();

        info!(slot, backend = "uinput", "Created Linux virtual gamepad");
        Ok(Self::Uinput {
            file,
            stop,
            ff_thread,
        })
    }

    fn create_uhid(
        slot: u8,
        haptics_queue: Arc<Mutex<VecDeque<GamepadHapticsEvent>>>,
    ) -> Result<Self, HostError> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open("/dev/uhid")
            .map_err(|e| HostError::Input(format!("failed to open /dev/uhid: {e}")))?;

        // Build `struct uhid_event` for UHID_CREATE2 (4380 bytes on Linux)
        let mut ev = vec![0u8; 4380];
        ev[0..4].copy_from_slice(&UHID_CREATE2.to_ne_bytes());
        let name = format!("PrismLink DualSense IMU #{}", slot + 1);
        let nb = name.as_bytes();
        ev[4..4 + nb.len().min(127)].copy_from_slice(&nb[..nb.len().min(127)]);
        // offset 4 + 128(name) + 64(phys) + 64(uniq) = 260: rd_size(u16), bus(u16), vendor(u32), product(u32), version(u32), country(u32), rd_data[...]
        ev[260..262].copy_from_slice(&(UHID_DUALSENSE_RDESC.len() as u16).to_ne_bytes());
        ev[262..264].copy_from_slice(&BUS_USB.to_ne_bytes());
        ev[264..268].copy_from_slice(&0x054Cu32.to_ne_bytes()); // Sony Corp
        ev[268..272].copy_from_slice(&0x0CE6u32.to_ne_bytes()); // DualSense
        ev[272..276].copy_from_slice(&0x0100u32.to_ne_bytes());
        ev[276..280].copy_from_slice(&0u32.to_ne_bytes());
        ev[280..280 + UHID_DUALSENSE_RDESC.len()].copy_from_slice(UHID_DUALSENSE_RDESC);

        file.write_all(&ev)
            .map_err(|e| HostError::Input(format!("UHID_CREATE2 failed: {e}")))?;

        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_bg = stop.clone();
        let mut reader = file
            .try_clone()
            .map_err(|e| HostError::Input(format!("uhid fd clone failed: {e}")))?;
        let out_thread = thread::Builder::new()
            .name(format!("prismlink-uhid-out-{slot}"))
            .spawn(move || {
                let mut buf = vec![0u8; 4380];
                while !stop_bg.load(std::sync::atomic::Ordering::Acquire) {
                    match reader.read(&mut buf) {
                        Ok(n) if n >= 4102 => {
                            let ev_type = u32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]);
                            if ev_type == UHID_OUTPUT {
                                // struct uhid_output_req: data[4096] at offset 4, size(u16) at 4100
                                let payload_size =
                                    usize::from(u16::from_ne_bytes([buf[4100], buf[4101]]));
                                if !(4..=4096).contains(&payload_size) {
                                    continue;
                                }
                                let low = u16::from(buf[4]) * 257;
                                let high = u16::from(buf[5]) * 257;
                                let lt = u16::from(buf[6]) * 257;
                                let rt = u16::from(buf[7]) * 257;
                                push_bounded_haptics(
                                    &haptics_queue,
                                    GamepadHapticsEvent {
                                        slot,
                                        low_freq_motor: low,
                                        high_freq_motor: high,
                                        left_trigger_motor: lt,
                                        right_trigger_motor: rt,
                                    },
                                );
                            }
                        }
                        _ => thread::sleep(Duration::from_millis(8)),
                    }
                }
            })
            .ok();

        info!(
            slot,
            backend = "uhid",
            "Created Linux UHID DualSense+IMU virtual gamepad"
        );
        Ok(Self::Uhid {
            file,
            stop,
            out_thread,
        })
    }

    fn update_state(&mut self, state: &GamepadState) -> Result<(), HostError> {
        match self {
            Self::Uinput { file, .. } => {
                let mut batch: Vec<InputEvent> = Vec::with_capacity(24);
                let mut push = |ev_type: u16, code: u16, value: i32| {
                    batch.push(InputEvent {
                        tv_sec: 0,
                        tv_usec: 0,
                        ev_type,
                        code,
                        value,
                    });
                };

                // Standard SDL3/XInput button bitmask mapping (bits 0..10) + D-pad (bits 11..14)
                let btn_map: &[(u32, u16)] = &[
                    (1 << 0, BTN_SOUTH),
                    (1 << 1, BTN_EAST),
                    (1 << 2, BTN_WEST),
                    (1 << 3, BTN_NORTH),
                    (1 << 4, BTN_SELECT),
                    (1 << 5, BTN_MODE),
                    (1 << 6, BTN_START),
                    (1 << 7, BTN_THUMBL),
                    (1 << 8, BTN_THUMBR),
                    (1 << 9, BTN_TL),
                    (1 << 10, BTN_TR),
                ];
                for &(mask, code) in btn_map {
                    push(EV_KEY, code, i32::from((state.buttons & mask) != 0));
                }
                let dpad_x = i32::from((state.buttons & (1 << 14)) != 0)
                    - i32::from((state.buttons & (1 << 13)) != 0);
                let dpad_y = i32::from((state.buttons & (1 << 12)) != 0)
                    - i32::from((state.buttons & (1 << 11)) != 0);

                push(EV_ABS, ABS_X, i32::from(state.left_stick_x));
                push(EV_ABS, ABS_Y, i32::from(state.left_stick_y));
                push(EV_ABS, ABS_RX, i32::from(state.right_stick_x));
                push(EV_ABS, ABS_RY, i32::from(state.right_stick_y));
                push(EV_ABS, ABS_Z, i32::from(state.left_trigger >> 8));
                push(EV_ABS, ABS_RZ, i32::from(state.right_trigger >> 8));
                push(EV_ABS, ABS_HAT0X, dpad_x);
                push(EV_ABS, ABS_HAT0Y, dpad_y);
                push(EV_SYN, SYN_REPORT, 0);

                let bytes = unsafe {
                    std::slice::from_raw_parts(
                        batch.as_ptr().cast::<u8>(),
                        batch.len() * std::mem::size_of::<InputEvent>(),
                    )
                };
                let _ = file.write_all(bytes);
                Ok(())
            }
            Self::Uhid { file, .. } => {
                // Pack 26-byte HID input report matching UHID_DUALSENSE_RDESC
                let mut report = [0u8; 26];
                report[0..2].copy_from_slice(&(state.buttons as u16).to_le_bytes());
                report[2..4].copy_from_slice(&state.left_stick_x.to_le_bytes());
                report[4..6].copy_from_slice(&state.left_stick_y.to_le_bytes());
                report[6..8].copy_from_slice(&state.right_stick_x.to_le_bytes());
                report[8..10].copy_from_slice(&state.right_stick_y.to_le_bytes());
                report[10..12].copy_from_slice(&state.left_trigger.to_le_bytes());
                report[12..14].copy_from_slice(&state.right_trigger.to_le_bytes());
                let gyro = state.gyro_xyz.unwrap_or([0; 3]);
                let accel = state.accel_xyz.unwrap_or([0; 3]);
                for i in 0..3 {
                    report[14 + i * 2..16 + i * 2].copy_from_slice(&gyro[i].to_le_bytes());
                    report[20 + i * 2..22 + i * 2].copy_from_slice(&accel[i].to_le_bytes());
                }

                let mut ev = [0u8; 4380];
                ev[0..4].copy_from_slice(&UHID_INPUT2.to_ne_bytes());
                ev[4..6].copy_from_slice(&(report.len() as u16).to_ne_bytes());
                ev[6..6 + report.len()].copy_from_slice(&report);
                let _ = file.write_all(&ev);
                Ok(())
            }
        }
    }
}

impl Drop for VirtualPadDevice {
    fn drop(&mut self) {
        match self {
            Self::Uinput {
                file,
                stop,
                ff_thread,
            } => {
                stop.store(true, std::sync::atomic::Ordering::Release);
                unsafe {
                    let _ = libc::ioctl(file.as_raw_fd(), UI_DEV_DESTROY);
                }
                if let Some(j) = ff_thread.take() {
                    let _ = j.join();
                }
            }
            Self::Uhid {
                file,
                stop,
                out_thread,
            } => {
                stop.store(true, std::sync::atomic::Ordering::Release);
                let mut ev = vec![0u8; 4380];
                ev[0..4].copy_from_slice(&UHID_DESTROY.to_ne_bytes());
                let _ = file.write_all(&ev);
                if let Some(j) = out_thread.take() {
                    let _ = j.join();
                }
            }
        }
    }
}

/// Linux `inputtino`-architecture multi-gamepad injector (`/dev/uinput` + `/dev/uhid`, 1–4 slots,
/// rumble force feedback & 6-axis gyro/accel IMU).
pub struct InputtinoGamepadInjector {
    uinput_available: bool,
    uhid_available: bool,
    slots: Mutex<[Option<VirtualPadDevice>; 4]>,
    haptics_queue: Arc<Mutex<VecDeque<GamepadHapticsEvent>>>,
}

impl Default for InputtinoGamepadInjector {
    fn default() -> Self {
        Self::new()
    }
}

impl InputtinoGamepadInjector {
    pub fn new() -> Self {
        let uinput_available = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/uinput")
            .is_ok();
        let uhid_available = OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/uhid")
            .is_ok();
        debug!(
            uinput_available,
            uhid_available, "Probed Linux virtual gamepad devices"
        );
        Self {
            uinput_available,
            uhid_available,
            slots: Mutex::new([None, None, None, None]),
            haptics_queue: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_HAPTICS_QUEUE))),
        }
    }

    pub fn has_uhid(&self) -> bool {
        self.uhid_available
    }
}

impl GamepadInjector for InputtinoGamepadInjector {
    fn is_supported(&self) -> bool {
        self.uinput_available || self.uhid_available
    }

    fn max_slots(&self) -> u8 {
        if self.is_supported() { 4 } else { 0 }
    }

    fn attach(&self, slot: u8, kind: GamepadKind) -> Result<(), HostError> {
        if slot >= 4 {
            return Err(HostError::Input(format!("invalid gamepad slot {slot}")));
        }
        let dev = match kind {
            GamepadKind::DualSense | GamepadKind::SwitchPro if self.uhid_available => {
                match VirtualPadDevice::create_uhid(slot, self.haptics_queue.clone()) {
                    Ok(d) => d,
                    Err(e) => {
                        warn!(error = %e, "UHID gamepad attach failed; gracefully falling back to /dev/uinput");
                        VirtualPadDevice::create_uinput(slot, self.haptics_queue.clone())?
                    }
                }
            }
            _ => VirtualPadDevice::create_uinput(slot, self.haptics_queue.clone())?,
        };
        self.slots.lock().unwrap()[slot as usize] = Some(dev);
        Ok(())
    }

    fn detach(&self, slot: u8) -> Result<(), HostError> {
        if (slot as usize) < 4 {
            self.slots.lock().unwrap()[slot as usize] = None;
        }
        Ok(())
    }

    fn update_state(&self, slot: u8, state: &GamepadState) -> Result<(), HostError> {
        if (slot as usize) >= 4 {
            return Ok(());
        }
        let mut guard = self.slots.lock().unwrap();
        if let Some(dev) = &mut guard[slot as usize] {
            dev.update_state(state)?;
        }
        Ok(())
    }

    fn poll_haptics(&self) -> Vec<GamepadHapticsEvent> {
        self.haptics_queue.lock().unwrap().drain(..).collect()
    }
}
