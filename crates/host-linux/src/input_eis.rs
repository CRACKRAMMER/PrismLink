use std::collections::{HashMap, HashSet};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::Duration;

use crossbeam_channel::{RecvTimeoutError, Sender};
use prismlink_host_core::{CursorCaptureSnapshot, HostError, InputInjector};
use prismlink_media_common::MouseButton;
use reis::ei;
use reis::event::{Device, DeviceCapability, EiEvent, EiEventConverter};
use tracing::{debug, info, warn};

use crate::clipboard_dbus::DbusSessionClipboardBackend;
use crate::clipboard_wayland::WaylandClipboardBackend;

/// Clipboard helper trait allowing EIS UTF-8/CJK paste injection on both `ext-data-control-v1`
/// and D-Bus / `wl-copy` fallback sessions.
pub trait DirectPasteClipboard: Send + Sync {
    fn set_direct_utf8_for_paste(&self, text: String);
}

impl DirectPasteClipboard for WaylandClipboardBackend {
    fn set_direct_utf8_for_paste(&self, text: String) {
        WaylandClipboardBackend::set_direct_utf8_for_paste(self, text);
    }
}

impl DirectPasteClipboard for DbusSessionClipboardBackend {
    fn set_direct_utf8_for_paste(&self, text: String) {
        DbusSessionClipboardBackend::set_direct_utf8_for_paste(self, text);
    }
}

/// Linux input-event-codes button constants.
const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_MIDDLE: u32 = 0x112;
const BTN_SIDE: u32 = 0x113;
const BTN_EXTRA: u32 = 0x114;

enum EisCmd {
    MouseRel(f32, f32),
    MouseAbs(f32, f32, u32),
    MouseBtn(u32, bool),
    MouseScroll(f32, f32),
    Key(u32, bool),
    TypeAscii(String),
    ReleaseAllKeys,
    ReleaseAllButtons,
    PasteUtf8 {
        clip: Arc<dyn DirectPasteClipboard>,
        text: String,
    },
}

struct EisState {
    context: ei::Context,
    converter: EiEventConverter,
    /// Dedicated relative pointer device (`ei_pointer`), e.g. KWin `"prismlink-host eis pointer"`.
    pointer_rel_dev: Option<Device>,
    /// Dedicated absolute pointer device (`ei_pointer_absolute` + `regions()`), e.g. KWin
    /// `"prismlink-host eis absolute device"`. MUST be tracked separately from relative pointer!
    pointer_abs_dev: Option<Device>,
    /// Fallback button/scroll devices if exposed separately from pointer devices.
    button_dev: Option<Device>,
    scroll_dev: Option<Device>,
    keyboard_dev: Option<Device>,
    /// Devices currently resumed by the EIS server (eligible for `start_emulating`).
    resumed_devs: Vec<Device>,
    /// Devices that currently have an active `start_emulating` transaction.
    emulating_devs: Vec<Device>,
    /// Evdev keycodes currently pressed on the EIS keyboard so disconnects can cleanly release
    /// all held keys/modifiers without wedging KWin/libeis across sessions.
    pressed_keys: HashSet<u32>,
    /// Evdev mouse button codes currently pressed, mapped to the exact EIS `Device` that emitted
    /// the press so Smart Hybrid transitions between `pointer_abs_dev` and `pointer_rel_dev` NEVER
    /// release a button on the wrong device and leave it permanently stuck in KWin/Mutter.
    pressed_buttons: HashMap<u32, Device>,
    emulation_seq: u32,
    last_pointer_abs: bool,
    last_abs_norm: Option<(f32, f32)>,
    fallback_width: u32,
    fallback_height: u32,
    scroll_v120_acc_x: f32,
    scroll_v120_acc_y: f32,
    warned_missing_kbd: bool,
    logged_first_key: bool,
}

impl EisState {
    fn now_us(&self) -> u64 {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: `clock_gettime(CLOCK_MONOTONIC, &mut ts)` writes into valid stack memory.
        if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) } == 0
            && ts.tv_sec >= 0
            && ts.tv_nsec >= 0
        {
            return (ts.tv_sec as u64)
                .saturating_mul(1_000_000)
                .saturating_add((ts.tv_nsec as u64) / 1_000);
        }
        1
    }

    fn serial(&self) -> u32 {
        self.converter.connection().serial()
    }

    fn flush(&self) {
        if let Err(e) = self.context.flush() {
            debug!(error = %e, "EIS socket flush error");
        }
    }

    fn register_device(&mut self, dev: &Device) {
        let has_rel = dev.has_capability(DeviceCapability::Pointer);
        let has_abs = dev.has_capability(DeviceCapability::PointerAbsolute);
        let has_btn = dev.has_capability(DeviceCapability::Button);
        let has_scroll = dev.has_capability(DeviceCapability::Scroll);
        let has_kbd = dev.has_capability(DeviceCapability::Keyboard);

        if has_rel {
            self.pointer_rel_dev = Some(dev.clone());
        }
        if has_abs {
            self.pointer_abs_dev = Some(dev.clone());
        }
        if has_btn {
            self.button_dev = Some(dev.clone());
        }
        if has_scroll {
            self.scroll_dev = Some(dev.clone());
        }
        if has_kbd {
            self.keyboard_dev = Some(dev.clone());
        }
    }

    fn unregister_device(&mut self, dev: &Device) {
        if self.pointer_rel_dev.as_ref() == Some(dev) {
            self.pointer_rel_dev = None;
        }
        if self.pointer_abs_dev.as_ref() == Some(dev) {
            self.pointer_abs_dev = None;
        }
        if self.button_dev.as_ref() == Some(dev) {
            self.button_dev = None;
        }
        if self.scroll_dev.as_ref() == Some(dev) {
            self.scroll_dev = None;
        }
        if self.keyboard_dev.as_ref() == Some(dev) {
            self.keyboard_dev = None;
            self.pressed_keys.clear();
        }
        self.resumed_devs.retain(|d| d != dev);
        self.emulating_devs.retain(|d| d != dev);
        self.pressed_buttons.retain(|_, d| d != dev);
    }

    /// Ensure `dev` is in an active `start_emulating` state. Returns `false` if the server has
    /// paused the device so callers never send input/frame events in `PAUSED`/`RESUMED` state
    /// (which would trigger a fatal `libeis` protocol disconnect).
    fn ensure_emulating(&mut self, dev: &Device) -> bool {
        if !self.resumed_devs.iter().any(|d| d == dev) {
            return false;
        }
        if !self.emulating_devs.iter().any(|d| d == dev) {
            self.emulation_seq = self.emulation_seq.wrapping_add(1).max(1);
            dev.device()
                .start_emulating(self.serial(), self.emulation_seq);
            self.emulating_devs.push(dev.clone());
            self.flush();
        }
        true
    }

    fn map_norm_to_abs_region(
        &self,
        dev: &Device,
        norm_x: f32,
        norm_y: f32,
        display_id: u32,
    ) -> (f32, f32) {
        let nx = norm_x.clamp(0.0, 1.0);
        let ny = norm_y.clamp(0.0, 1.0);
        let regions = dev.regions();
        if !regions.is_empty() {
            if let Some(reg) = regions.get(display_id as usize)
                && reg.width > 0
                && reg.height > 0
            {
                let px = reg.x as f32 + nx * reg.width as f32;
                let py = reg.y as f32 + ny * reg.height as f32;
                return (px, py);
            }
            let mut min_x = u32::MAX;
            let mut min_y = u32::MAX;
            let mut max_x = 0u32;
            let mut max_y = 0u32;
            for r in regions {
                if r.width > 0 && r.height > 0 {
                    min_x = min_x.min(r.x);
                    min_y = min_y.min(r.y);
                    max_x = max_x.max(r.x.saturating_add(r.width));
                    max_y = max_y.max(r.y.saturating_add(r.height));
                }
            }
            if max_x > min_x && max_y > min_y {
                let px = min_x as f32 + nx * (max_x - min_x) as f32;
                let py = min_y as f32 + ny * (max_y - min_y) as f32;
                return (px, py);
            }
        }
        let w = self.fallback_width.max(1) as f32;
        let h = self.fallback_height.max(1) as f32;
        (nx * w, ny * h)
    }

    fn pick_button_device(&self) -> Option<Device> {
        if self.last_pointer_abs
            && let Some(dev) = &self.pointer_abs_dev
            && dev.interface::<ei::Button>().is_some()
        {
            return Some(dev.clone());
        }
        if let Some(dev) = &self.pointer_rel_dev
            && dev.interface::<ei::Button>().is_some()
        {
            return Some(dev.clone());
        }
        if let Some(dev) = &self.pointer_abs_dev
            && dev.interface::<ei::Button>().is_some()
        {
            return Some(dev.clone());
        }
        self.button_dev.clone()
    }

    fn pick_scroll_device(&self) -> Option<Device> {
        if self.last_pointer_abs
            && let Some(dev) = &self.pointer_abs_dev
            && dev.interface::<ei::Scroll>().is_some()
        {
            return Some(dev.clone());
        }
        if let Some(dev) = &self.pointer_rel_dev
            && dev.interface::<ei::Scroll>().is_some()
        {
            return Some(dev.clone());
        }
        if let Some(dev) = &self.pointer_abs_dev
            && dev.interface::<ei::Scroll>().is_some()
        {
            return Some(dev.clone());
        }
        self.scroll_dev.clone()
    }

    fn pump_pending(&mut self) {
        // Drain all available non-blocking bytes from the EIS socket.
        loop {
            match self.context.read() {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        while let Some(res) = self.context.pending_event() {
            if let reis::PendingRequestResult::Request(proto_ev) = res
                && let Err(e) = self.converter.handle_event(proto_ev)
            {
                warn!(error = ?e, "EIS converter failed to process server event");
            }
        }
        while let Some(ev) = self.converter.next_event() {
            match ev {
                EiEvent::SeatAdded(seat_ev) => {
                    let caps = DeviceCapability::Pointer
                        | DeviceCapability::PointerAbsolute
                        | DeviceCapability::Button
                        | DeviceCapability::Scroll
                        | DeviceCapability::Keyboard;
                    seat_ev.seat.bind_capabilities(caps);
                    self.flush();
                }
                EiEvent::SeatRemoved(_) => {}
                EiEvent::DeviceAdded(dev_ev) => {
                    let dev = dev_ev.device;
                    let regions_desc: Vec<String> = dev
                        .regions()
                        .iter()
                        .map(|r| format!("{}x{}+{}+{}", r.width, r.height, r.x, r.y))
                        .collect();
                    let dev_ver = dev.device().version();
                    info!(
                        name = ?dev.name(),
                        version = dev_ver,
                        rel = dev.has_capability(DeviceCapability::Pointer),
                        abs = dev.has_capability(DeviceCapability::PointerAbsolute),
                        btn = dev.has_capability(DeviceCapability::Button),
                        scroll = dev.has_capability(DeviceCapability::Scroll),
                        kbd = dev.has_capability(DeviceCapability::Keyboard),
                        regions = ?regions_desc,
                        "EIS device added"
                    );
                    if dev_ver >= 3 {
                        // `ei_device` v3 servers wait for `ready()` before transitioning to resumed.
                        dev.device().ready();
                        self.flush();
                    }
                    self.register_device(&dev);
                }
                EiEvent::DeviceResumed(resumed) => {
                    let dev = resumed.device;
                    self.register_device(&dev);
                    if !self.resumed_devs.iter().any(|d| d == &dev) {
                        self.resumed_devs.push(dev.clone());
                    }
                    self.ensure_emulating(&dev);
                    debug!(
                        name = ?dev.name(),
                        serial = self.serial(),
                        seq = self.emulation_seq,
                        "EIS device resumed & emulating"
                    );
                }
                EiEvent::DevicePaused(paused) => {
                    self.resumed_devs.retain(|d| d != &paused.device);
                    self.emulating_devs.retain(|d| d != &paused.device);
                    if self.keyboard_dev.as_ref() == Some(&paused.device) {
                        self.pressed_keys.clear();
                    }
                    self.pressed_buttons.retain(|_, d| d != &paused.device);
                    debug!(name = ?paused.device.name(), "EIS device paused");
                }
                EiEvent::DeviceRemoved(rem) => {
                    self.unregister_device(&rem.device);
                }
                EiEvent::KeyboardModifiers(mods) => {
                    debug!(
                        serial = mods.serial,
                        depressed = mods.depressed,
                        locked = mods.locked,
                        group = mods.group,
                        "EIS keyboard modifiers updated"
                    );
                }
                EiEvent::Disconnected(disc) => {
                    self.resumed_devs.clear();
                    self.emulating_devs.clear();
                    self.pressed_keys.clear();
                    self.pressed_buttons.clear();
                    warn!(
                        reason = ?disc.reason,
                        explanation = ?disc.explanation,
                        "EIS server disconnected"
                    );
                }
                _ => {}
            }
        }
    }

    fn handle_cmd_batch(&mut self, first: EisCmd, rx: &crossbeam_channel::Receiver<EisCmd>) {
        self.pump_pending();
        let mut batch = Vec::with_capacity(16);
        batch.push(first);
        while batch.len() < 32 {
            match rx.try_recv() {
                Ok(cmd) => batch.push(cmd),
                Err(_) => break,
            }
        }

        // Coalesce adjacent MouseRel deltas into a single motion_relative to reduce EIS syscalls.
        let mut coalesced: Vec<EisCmd> = Vec::with_capacity(batch.len());
        for cmd in batch {
            match (coalesced.last_mut(), cmd) {
                (Some(EisCmd::MouseRel(ax, ay)), EisCmd::MouseRel(dx, dy)) => {
                    *ax += dx;
                    *ay += dy;
                }
                (_, other) => coalesced.push(other),
            }
        }

        let mut touched_devs: Vec<Device> = Vec::with_capacity(4);
        let mark_touched = |touched: &mut Vec<Device>, dev: &Device| {
            if !touched.iter().any(|d| d == dev) {
                touched.push(dev.clone());
            }
        };

        for cmd in coalesced {
            match cmd {
                EisCmd::MouseRel(dx, dy) => {
                    self.last_pointer_abs = false;
                    if let Some(dev) = self.pointer_rel_dev.clone()
                        && let Some(ptr) = dev.interface::<ei::Pointer>()
                        && self.ensure_emulating(&dev)
                    {
                        ptr.motion_relative(dx, dy);
                        mark_touched(&mut touched_devs, &dev);
                    }
                }
                EisCmd::MouseAbs(norm_x, norm_y, display_id) => {
                    let nx = norm_x.clamp(0.0, 1.0);
                    let ny = norm_y.clamp(0.0, 1.0);
                    if let Some(dev) = self.pointer_abs_dev.clone()
                        && let Some(abs) = dev.interface::<ei::PointerAbsolute>()
                        && self.ensure_emulating(&dev)
                    {
                        self.last_pointer_abs = true;
                        self.last_abs_norm = Some((nx, ny));
                        let (px, py) = self.map_norm_to_abs_region(&dev, nx, ny, display_id);
                        abs.motion_absolute(px, py);
                        mark_touched(&mut touched_devs, &dev);
                    } else if let Some(dev) = self.pointer_rel_dev.clone()
                        && let Some(ptr) = dev.interface::<ei::Pointer>()
                    {
                        if let Some((prev_x, prev_y)) = self.last_abs_norm {
                            let dx = (nx - prev_x) * self.fallback_width.max(1) as f32;
                            let dy = (ny - prev_y) * self.fallback_height.max(1) as f32;
                            if (dx.abs() > 0.01 || dy.abs() > 0.01) && self.ensure_emulating(&dev) {
                                ptr.motion_relative(dx, dy);
                                mark_touched(&mut touched_devs, &dev);
                            }
                        }
                        self.last_abs_norm = Some((nx, ny));
                    }
                }
                EisCmd::MouseBtn(code, pressed) => {
                    if !touched_devs.is_empty() {
                        let ts = self.now_us();
                        let serial = self.serial();
                        for tdev in touched_devs.drain(..) {
                            tdev.device().frame(serial, ts);
                        }
                    }
                    if pressed {
                        if let Some(dev) = self.pick_button_device()
                            && let Some(btn) = dev.interface::<ei::Button>()
                            && self.ensure_emulating(&dev)
                        {
                            // If this button was previously pressed on a different EIS pointer
                            // device (e.g. abs -> rel switch), cleanly release the old one first.
                            if let Some(prev_dev) = self.pressed_buttons.insert(code, dev.clone())
                                && prev_dev != dev
                                && let Some(prev_btn) = prev_dev.interface::<ei::Button>()
                                && self.ensure_emulating(&prev_dev)
                            {
                                prev_btn.button(code, ei::button::ButtonState::Released);
                                let ts = self.now_us();
                                prev_dev.device().frame(self.serial(), ts);
                            }
                            btn.button(code, ei::button::ButtonState::Press);
                            let ts = self.now_us();
                            dev.device().frame(self.serial(), ts);
                        }
                    } else {
                        let target_dev = self
                            .pressed_buttons
                            .remove(&code)
                            .or_else(|| self.pick_button_device());
                        if let Some(dev) = target_dev
                            && let Some(btn) = dev.interface::<ei::Button>()
                            && self.ensure_emulating(&dev)
                        {
                            btn.button(code, ei::button::ButtonState::Released);
                            let ts = self.now_us();
                            dev.device().frame(self.serial(), ts);
                        }
                    }
                }
                EisCmd::MouseScroll(dx, dy) => {
                    if !dx.is_finite() || !dy.is_finite() {
                        continue;
                    }
                    if let Some(dev) = self.pick_scroll_device()
                        && let Some(scroll) = dev.interface::<ei::Scroll>()
                        && self.ensure_emulating(&dev)
                    {
                        // High-resolution Wayland/libei `v120` discrete scroll (1 standard detent = 120,
                        // typically ~3 lines in GTK/Qt/Chromium/terminals vs the previous tiny 15px).
                        let delta_x = dx * 120.0;
                        let delta_y = -dy * 120.0;
                        if (delta_x > 0.0 && self.scroll_v120_acc_x < 0.0)
                            || (delta_x < 0.0 && self.scroll_v120_acc_x > 0.0)
                        {
                            self.scroll_v120_acc_x = 0.0;
                        }
                        if (delta_y > 0.0 && self.scroll_v120_acc_y < 0.0)
                            || (delta_y < 0.0 && self.scroll_v120_acc_y > 0.0)
                        {
                            self.scroll_v120_acc_y = 0.0;
                        }
                        self.scroll_v120_acc_x += delta_x;
                        self.scroll_v120_acc_y += delta_y;
                        let raw_x = self.scroll_v120_acc_x.trunc();
                        let raw_y = self.scroll_v120_acc_y.trunc();
                        self.scroll_v120_acc_x -= raw_x;
                        self.scroll_v120_acc_y -= raw_y;
                        let step_x = (raw_x as i32).clamp(-12_000, 12_000);
                        let step_y = (raw_y as i32).clamp(-12_000, 12_000);
                        if step_x != 0 || step_y != 0 {
                            scroll.scroll_discrete(step_x, step_y);
                            mark_touched(&mut touched_devs, &dev);
                        }
                    }
                }
                EisCmd::Key(evdev_code, pressed) => {
                    if let Some(dev) = self.keyboard_dev.clone()
                        && let Some(kbd) = dev.interface::<ei::Keyboard>()
                    {
                        if self.ensure_emulating(&dev) {
                            if pressed {
                                self.pressed_keys.insert(evdev_code);
                            } else {
                                self.pressed_keys.remove(&evdev_code);
                            }
                            if !self.logged_first_key {
                                self.logged_first_key = true;
                                debug!(
                                    evdev_code,
                                    pressed,
                                    serial = self.serial(),
                                    "First EIS keyboard event dispatched to compositor"
                                );
                            }
                            let state = if pressed {
                                ei::keyboard::KeyState::Press
                            } else {
                                ei::keyboard::KeyState::Released
                            };
                            kbd.key(evdev_code, state);
                            let ts = self.now_us();
                            dev.device().frame(self.serial(), ts);
                        }
                    } else if !self.warned_missing_kbd {
                        self.warned_missing_kbd = true;
                        warn!("EIS keyboard device unavailable; key event dropped");
                    }
                }
                EisCmd::ReleaseAllKeys => {
                    if !self.pressed_keys.is_empty()
                        && let Some(dev) = self.keyboard_dev.clone()
                        && let Some(kbd) = dev.interface::<ei::Keyboard>()
                        && self.ensure_emulating(&dev)
                    {
                        let held: Vec<u32> = self.pressed_keys.drain().collect();
                        debug!(
                            count = held.len(),
                            "Releasing held EIS keyboard keys on session reset"
                        );
                        let serial = self.serial();
                        for evdev_code in held {
                            kbd.key(evdev_code, ei::keyboard::KeyState::Released);
                            let ts = self.now_us();
                            dev.device().frame(serial, ts);
                        }
                    } else {
                        self.pressed_keys.clear();
                    }
                }
                EisCmd::ReleaseAllButtons => {
                    if !self.pressed_buttons.is_empty() {
                        let held: Vec<(u32, Device)> = self.pressed_buttons.drain().collect();
                        let serial = self.serial();
                        for (code, dev) in held {
                            if let Some(btn) = dev.interface::<ei::Button>()
                                && self.ensure_emulating(&dev)
                            {
                                btn.button(code, ei::button::ButtonState::Released);
                                let ts = self.now_us();
                                dev.device().frame(serial, ts);
                            }
                        }
                    }
                }
                EisCmd::TypeAscii(text) => {
                    if let Some(dev) = self.keyboard_dev.clone()
                        && let Some(kbd) = dev.interface::<ei::Keyboard>()
                        && self.ensure_emulating(&dev)
                    {
                        const KEY_LEFTSHIFT: u32 = 42;
                        let mut shift_down = false;
                        let serial = self.serial();
                        for ch in text.chars() {
                            if let Some((code, shift)) = ascii_to_evdev(ch) {
                                if shift && !shift_down {
                                    kbd.key(KEY_LEFTSHIFT, ei::keyboard::KeyState::Press);
                                    dev.device().frame(serial, self.now_us());
                                    shift_down = true;
                                } else if !shift && shift_down {
                                    kbd.key(KEY_LEFTSHIFT, ei::keyboard::KeyState::Released);
                                    dev.device().frame(serial, self.now_us());
                                    shift_down = false;
                                }
                                kbd.key(code, ei::keyboard::KeyState::Press);
                                dev.device().frame(serial, self.now_us());
                                kbd.key(code, ei::keyboard::KeyState::Released);
                                dev.device().frame(serial, self.now_us());
                            }
                        }
                        if shift_down {
                            kbd.key(KEY_LEFTSHIFT, ei::keyboard::KeyState::Released);
                            dev.device().frame(serial, self.now_us());
                        }
                    }
                }
                EisCmd::PasteUtf8 { clip, text } => {
                    // Flush any prior events, set clipboard on this dedicated OS thread, sleep 25ms
                    // (off Tokio workers!), then inject Ctrl+V.
                    let ts = self.now_us();
                    let serial = self.serial();
                    for dev in touched_devs.drain(..) {
                        dev.device().frame(serial, ts);
                    }
                    self.flush();
                    clip.set_direct_utf8_for_paste(text);
                    thread::sleep(Duration::from_millis(25));
                    if let Some(dev) = self.keyboard_dev.clone()
                        && let Some(kbd) = dev.interface::<ei::Keyboard>()
                        && self.ensure_emulating(&dev)
                    {
                        const KEY_LEFTCTRL: u32 = 29;
                        const KEY_V: u32 = 47;
                        let serial = self.serial();
                        for (code, st) in [
                            (KEY_LEFTCTRL, ei::keyboard::KeyState::Press),
                            (KEY_V, ei::keyboard::KeyState::Press),
                            (KEY_V, ei::keyboard::KeyState::Released),
                            (KEY_LEFTCTRL, ei::keyboard::KeyState::Released),
                        ] {
                            kbd.key(code, st);
                            let t = self.now_us();
                            dev.device().frame(serial, t);
                        }
                    }
                }
            }
        }

        if !touched_devs.is_empty() {
            let ts = self.now_us();
            let serial = self.serial();
            for dev in touched_devs {
                dev.device().frame(serial, ts);
            }
        }
        self.flush();
    }
}

/// Unified Linux `libei` (`reis`) input injector consuming the EIS `OwnedFd` provided by
/// either P1 KDE KWin (`org.kde.KWin.EIS.RemoteDesktop`), P2 GNOME Mutter, or P4 XDG Portal (`ConnectToEIS`).
///
/// Owns a dedicated OS thread pinning `!Send` `EiEventConverter`, fed via lock-free `crossbeam_channel`.
pub struct EisInputInjector {
    tx: Sender<EisCmd>,
    clipboard_helper: RwLock<Option<Arc<dyn DirectPasteClipboard>>>,
}

impl EisInputInjector {
    pub fn with_clipboard_helper(self, clip: Arc<dyn DirectPasteClipboard>) -> Self {
        *self.clipboard_helper.write().unwrap() = Some(clip);
        self
    }

    pub fn set_clipboard_helper(&self, clip: Arc<dyn DirectPasteClipboard>) {
        *self.clipboard_helper.write().unwrap() = Some(clip);
    }

    pub fn from_eis_fd(eis_fd: OwnedFd) -> Result<Self, HostError> {
        Self::from_eis_fd_with_fallback(eis_fd, 1920, 1080)
    }

    pub fn from_eis_fd_with_fallback(
        eis_fd: OwnedFd,
        fallback_width: u32,
        fallback_height: u32,
    ) -> Result<Self, HostError> {
        let (tx, rx) = crossbeam_channel::bounded::<EisCmd>(1024);
        let (init_tx, init_rx) = crossbeam_channel::bounded::<Result<(), HostError>>(1);

        thread::Builder::new()
            .name("prismlink-eis-input".into())
            .spawn(move || {
                let init_res = (|| -> Result<EisState, HostError> {
                    let stream = UnixStream::from(eis_fd);
                    let stream_nonblock = stream.try_clone().map_err(|e| {
                        HostError::Input(format!("clone EIS UnixStream failed: {e}"))
                    })?;

                    let context = ei::Context::new(stream).map_err(|e| {
                        HostError::Input(format!("reis ei::Context::new failed: {e}"))
                    })?;

                    let resp = reis::handshake::ei_handshake_blocking(
                        &context,
                        "prismlink-host",
                        ei::handshake::ContextType::Sender,
                    )
                    .map_err(|e| HostError::Input(format!("EIS handshake failed: {e}")))?;

                    let _ = stream_nonblock.set_nonblocking(true);
                    let converter = EiEventConverter::new(&context, resp);
                    let mut state = EisState {
                        context,
                        converter,
                        pointer_rel_dev: None,
                        pointer_abs_dev: None,
                        button_dev: None,
                        scroll_dev: None,
                        keyboard_dev: None,
                        resumed_devs: Vec::new(),
                        emulating_devs: Vec::new(),
                        pressed_keys: HashSet::new(),
                        pressed_buttons: HashMap::new(),
                        emulation_seq: 0,
                        last_pointer_abs: false,
                        last_abs_norm: None,
                        fallback_width: fallback_width.max(1),
                        fallback_height: fallback_height.max(1),
                        scroll_v120_acc_x: 0.0,
                        scroll_v120_acc_y: 0.0,
                        warned_missing_kbd: false,
                        logged_first_key: false,
                    };

                    // Wait for SeatAdded -> DeviceAdded -> DeviceResumed across relative, absolute, and keyboard devices
                    for _ in 0..35 {
                        state.pump_pending();
                        let ready = state.keyboard_dev.is_some()
                            && state.pointer_rel_dev.is_some()
                            && state.pointer_abs_dev.is_some()
                            && state.emulating_devs.len() >= 3;
                        if ready {
                            break;
                        }
                        thread::sleep(Duration::from_millis(10));
                    }

                    info!(
                        has_pointer_rel = state.pointer_rel_dev.is_some(),
                        has_pointer_abs = state.pointer_abs_dev.is_some(),
                        has_keyboard = state.keyboard_dev.is_some(),
                        emulating_count = state.emulating_devs.len(),
                        "EIS input injector initialized via reis"
                    );
                    Ok(state)
                })();

                match init_res {
                    Ok(mut state) => {
                        let _ = init_tx.send(Ok(()));
                        loop {
                            match rx.recv_timeout(Duration::from_millis(50)) {
                                Ok(cmd) => state.handle_cmd_batch(cmd, &rx),
                                Err(RecvTimeoutError::Timeout) => state.pump_pending(),
                                Err(RecvTimeoutError::Disconnected) => break,
                            }
                        }
                    }
                    Err(e) => {
                        let _ = init_tx.send(Err(e));
                    }
                }
            })
            .map_err(HostError::Io)?;

        init_rx
            .recv()
            .map_err(|_| HostError::Input("EIS worker thread exited unexpectedly".into()))??;

        Ok(Self {
            tx,
            clipboard_helper: RwLock::new(None),
        })
    }
}

impl InputInjector for EisInputInjector {
    fn move_mouse_relative(&self, dx: f32, dy: f32) -> Result<(), HostError> {
        let _ = self.tx.try_send(EisCmd::MouseRel(dx, dy));
        Ok(())
    }

    fn move_mouse_absolute(
        &self,
        norm_x: f32,
        norm_y: f32,
        display_id: u32,
    ) -> Result<(), HostError> {
        let _ = self
            .tx
            .try_send(EisCmd::MouseAbs(norm_x, norm_y, display_id));
        Ok(())
    }

    fn mouse_button(&self, button: MouseButton, pressed: bool) -> Result<(), HostError> {
        let code = match button {
            MouseButton::Left => BTN_LEFT,
            MouseButton::Right => BTN_RIGHT,
            MouseButton::Middle => BTN_MIDDLE,
            MouseButton::SideBack => BTN_SIDE,
            MouseButton::SideForward => BTN_EXTRA,
        };
        let _ = self.tx.try_send(EisCmd::MouseBtn(code, pressed));
        Ok(())
    }

    fn mouse_scroll(&self, delta_x: f32, delta_y: f32) -> Result<(), HostError> {
        if !delta_x.is_finite() || !delta_y.is_finite() {
            return Ok(());
        }
        let _ = self.tx.try_send(EisCmd::MouseScroll(delta_x, delta_y));
        Ok(())
    }

    fn key_event(&self, hid_usage: u16, pressed: bool) -> Result<(), HostError> {
        if let Some(evdev_code) = hid_usage_to_evdev(hid_usage) {
            let _ = self.tx.try_send(EisCmd::Key(evdev_code, pressed));
        }
        Ok(())
    }

    fn release_all_keys(&self) -> Result<(), HostError> {
        let _ = self.tx.try_send(EisCmd::ReleaseAllKeys);
        Ok(())
    }

    fn release_all_mouse_buttons(&self) -> Result<(), HostError> {
        let _ = self.tx.try_send(EisCmd::ReleaseAllButtons);
        Ok(())
    }

    fn query_cursor_capture_state(&self) -> Option<CursorCaptureSnapshot> {
        probe_x11_cursor_capture_state()
    }

    fn inject_utf8_text(&self, text: &str) -> Result<(), HostError> {
        if text.is_empty() {
            return Ok(());
        }
        // Strictly cap length & never block Tokio workers on synchronous `tx.send()` (R2-H10).
        const MAX_INJECT_BYTES: usize = 4096;
        let bounded = if text.len() > MAX_INJECT_BYTES {
            let mut end = MAX_INJECT_BYTES;
            while !text.is_char_boundary(end) && end > 0 {
                end -= 1;
            }
            &text[..end]
        } else {
            text
        };
        // Short pure printable ASCII -> dispatch as a single atomic `TypeAscii` command onto
        // the EIS thread so bounded channel overflow can NEVER leave KEY_LEFTSHIFT stuck down.
        if bounded.len() <= 200 && bounded.chars().all(|c| ascii_to_evdev(c).is_some()) {
            let _ = self.tx.try_send(EisCmd::TypeAscii(bounded.to_owned()));
            return Ok(());
        }
        // Multi-byte Unicode / CJK / Emoji / long strings -> anti-loop Wayland clipboard write + Ctrl+V paste
        // Dispatched onto the dedicated EIS OS thread so Tokio workers never block.
        if let Some(clip) = self.clipboard_helper.read().unwrap().clone() {
            let _ = self.tx.try_send(EisCmd::PasteUtf8 {
                clip,
                text: bounded.to_owned(),
            });
            return Ok(());
        }
        warn!(
            len = bounded.len(),
            "UTF-8/long ASR text injection requires Wayland ext-data-control clipboard"
        );
        Ok(())
    }
}

pub(crate) fn ascii_to_evdev(c: char) -> Option<(u32, bool)> {
    let pair = match c {
        'a' => (30, false),
        'b' => (48, false),
        'c' => (46, false),
        'd' => (32, false),
        'e' => (18, false),
        'f' => (33, false),
        'g' => (34, false),
        'h' => (35, false),
        'i' => (23, false),
        'j' => (36, false),
        'k' => (37, false),
        'l' => (38, false),
        'm' => (50, false),
        'n' => (49, false),
        'o' => (24, false),
        'p' => (25, false),
        'q' => (16, false),
        'r' => (19, false),
        's' => (31, false),
        't' => (20, false),
        'u' => (22, false),
        'v' => (47, false),
        'w' => (17, false),
        'x' => (45, false),
        'y' => (21, false),
        'z' => (44, false),
        'A'..='Z' => {
            let (code, _) = ascii_to_evdev(c.to_ascii_lowercase())?;
            (code, true)
        }
        '1' => (2, false),
        '2' => (3, false),
        '3' => (4, false),
        '4' => (5, false),
        '5' => (6, false),
        '6' => (7, false),
        '7' => (8, false),
        '8' => (9, false),
        '9' => (10, false),
        '0' => (11, false),
        '!' => (2, true),
        '@' => (3, true),
        '#' => (4, true),
        '$' => (5, true),
        '%' => (6, true),
        '^' => (7, true),
        '&' => (8, true),
        '*' => (9, true),
        '(' => (10, true),
        ')' => (11, true),
        '-' => (12, false),
        '_' => (12, true),
        '=' => (13, false),
        '+' => (13, true),
        '[' => (26, false),
        '{' => (26, true),
        ']' => (27, false),
        '}' => (27, true),
        ';' => (39, false),
        ':' => (39, true),
        '\'' => (40, false),
        '"' => (40, true),
        ',' => (51, false),
        '<' => (51, true),
        '.' => (52, false),
        '>' => (52, true),
        '/' => (53, false),
        '?' => (53, true),
        '\\' => (43, false),
        '|' => (43, true),
        ' ' => (57, false),
        '\n' => (28, false),
        '\t' => (15, false),
        _ => return None,
    };
    Some(pair)
}

/// Fallback no-op input injector used exclusively in `--test-pattern` headless benchmark mode.
#[derive(Debug, Default)]
pub struct NoopInputInjector;

impl InputInjector for NoopInputInjector {
    fn move_mouse_relative(&self, _dx: f32, _dy: f32) -> Result<(), HostError> {
        Ok(())
    }
    fn move_mouse_absolute(&self, _x: f32, _y: f32, _d: u32) -> Result<(), HostError> {
        Ok(())
    }
    fn mouse_button(&self, _b: MouseButton, _p: bool) -> Result<(), HostError> {
        Ok(())
    }
    fn mouse_scroll(&self, _dx: f32, _dy: f32) -> Result<(), HostError> {
        Ok(())
    }
    fn key_event(&self, _hid: u16, _p: bool) -> Result<(), HostError> {
        Ok(())
    }
    fn inject_utf8_text(&self, _t: &str) -> Result<(), HostError> {
        Ok(())
    }
}

/// Complete USB HID Usage Page 0x07 (also native SDL3 Scancode!) -> Linux `evdev` keycode mapping.
pub fn hid_usage_to_evdev(hid: u16) -> Option<u32> {
    match hid {
        0x04 => Some(30),  // A
        0x05 => Some(48),  // B
        0x06 => Some(46),  // C
        0x07 => Some(32),  // D
        0x08 => Some(18),  // E
        0x09 => Some(33),  // F
        0x0A => Some(34),  // G
        0x0B => Some(35),  // H
        0x0C => Some(23),  // I
        0x0D => Some(36),  // J
        0x0E => Some(37),  // K
        0x0F => Some(38),  // L
        0x10 => Some(50),  // M
        0x11 => Some(49),  // N
        0x12 => Some(24),  // O
        0x13 => Some(25),  // P
        0x14 => Some(16),  // Q
        0x15 => Some(19),  // R
        0x16 => Some(31),  // S
        0x17 => Some(20),  // T
        0x18 => Some(22),  // U
        0x19 => Some(47),  // V
        0x1A => Some(17),  // W
        0x1B => Some(45),  // X
        0x1C => Some(21),  // Y
        0x1D => Some(44),  // Z
        0x1E => Some(2),   // 1
        0x1F => Some(3),   // 2
        0x20 => Some(4),   // 3
        0x21 => Some(5),   // 4
        0x22 => Some(6),   // 5
        0x23 => Some(7),   // 6
        0x24 => Some(8),   // 7
        0x25 => Some(9),   // 8
        0x26 => Some(10),  // 9
        0x27 => Some(11),  // 0
        0x28 => Some(28),  // Enter
        0x29 => Some(1),   // Esc
        0x2A => Some(14),  // Backspace
        0x2B => Some(15),  // Tab
        0x2C => Some(57),  // Space
        0x2D => Some(12),  // Minus
        0x2E => Some(13),  // Equal
        0x2F => Some(26),  // LeftBrace
        0x30 => Some(27),  // RightBrace
        0x31 => Some(43),  // Backslash
        0x32 => Some(43),  // Non-US Hash
        0x33 => Some(39),  // Semicolon
        0x34 => Some(40),  // Apostrophe
        0x35 => Some(41),  // Grave
        0x36 => Some(51),  // Comma
        0x37 => Some(52),  // Dot
        0x38 => Some(53),  // Slash
        0x39 => Some(58),  // CapsLock
        0x3A => Some(59),  // F1
        0x3B => Some(60),  // F2
        0x3C => Some(61),  // F3
        0x3D => Some(62),  // F4
        0x3E => Some(63),  // F5
        0x3F => Some(64),  // F6
        0x40 => Some(65),  // F7
        0x41 => Some(66),  // F8
        0x42 => Some(67),  // F9
        0x43 => Some(68),  // F10
        0x44 => Some(87),  // F11
        0x45 => Some(88),  // F12
        0x46 => Some(99),  // PrintScreen (KEY_SYSRQ)
        0x47 => Some(70),  // ScrollLock
        0x48 => Some(119), // Pause
        0x49 => Some(110), // Insert
        0x4A => Some(102), // Home
        0x4B => Some(104), // PageUp
        0x4C => Some(111), // Delete
        0x4D => Some(107), // End
        0x4E => Some(109), // PageDown
        0x4F => Some(106), // Right
        0x50 => Some(105), // Left
        0x51 => Some(108), // Down
        0x52 => Some(103), // Up
        0x53 => Some(69),  // NumLock
        0x54 => Some(98),  // KP /
        0x55 => Some(55),  // KP *
        0x56 => Some(74),  // KP -
        0x57 => Some(78),  // KP +
        0x58 => Some(96),  // KP Enter
        0x59 => Some(79),  // KP 1
        0x5A => Some(80),  // KP 2
        0x5B => Some(81),  // KP 3
        0x5C => Some(75),  // KP 4
        0x5D => Some(76),  // KP 5
        0x5E => Some(77),  // KP 6
        0x5F => Some(71),  // KP 7
        0x60 => Some(72),  // KP 8
        0x61 => Some(73),  // KP 9
        0x62 => Some(82),  // KP 0
        0x63 => Some(83),  // KP .
        0x64 => Some(86),  // Non-US Backslash (KEY_102ND)
        0x65 => Some(127), // Application / Menu (KEY_COMPOSE)
        0xE0 => Some(29),  // LCtrl
        0xE1 => Some(42),  // LShift
        0xE2 => Some(56),  // LAlt
        0xE3 => Some(125), // LMeta / Super
        0xE4 => Some(97),  // RCtrl
        0xE5 => Some(54),  // RShift
        0xE6 => Some(100), // RAlt
        0xE7 => Some(126), // RMeta / Super
        _ => None,
    }
}

/// Lightweight optional X11/XWayland cursor visibility probe via `dlopen(libX11.so.6, libXfixes.so.3)`.
/// Detects transparent/blank 1x1 hidden cursors used by Steam/Proton/Wine/X11 FPS games without
/// interfering with compositor pointer grabs. Returns `None` on pure Wayland (no `DISPLAY`).
pub(crate) fn probe_x11_cursor_capture_state() -> Option<CursorCaptureSnapshot> {
    use std::ffi::{c_char, c_int, c_short, c_ulong, c_ushort, c_void};
    use std::sync::{Mutex, OnceLock};

    #[repr(C)]
    struct XFixesCursorImage {
        x: c_short,
        y: c_short,
        width: c_ushort,
        height: c_ushort,
        xhot: c_ushort,
        yhot: c_ushort,
        cursor_serial: c_ulong,
        pixels: *const c_ulong,
    }

    type XOpenDisplayFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
    type XFreeFn = unsafe extern "C" fn(*mut c_void) -> c_int;
    type XGetInputFocusFn = unsafe extern "C" fn(*mut c_void, *mut c_ulong, *mut c_int) -> c_int;
    type XErrorHandlerFn = unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int;
    type XSetErrorHandlerFn =
        unsafe extern "C" fn(Option<XErrorHandlerFn>) -> Option<XErrorHandlerFn>;
    type XFixesGetCursorImageFn = unsafe extern "C" fn(*mut c_void) -> *mut XFixesCursorImage;

    unsafe extern "C" fn ignore_x11_error(_dpy: *mut c_void, _ev: *mut c_void) -> c_int {
        0
    }

    struct X11Probe {
        dpy: *mut c_void,
        x_free: XFreeFn,
        get_input_focus: Option<XGetInputFocusFn>,
        get_cursor_image: XFixesGetCursorImageFn,
    }
    // SAFETY: Protected by a process-wide Mutex so only one thread ever touches `dpy` at a time.
    unsafe impl Send for X11Probe {}

    static PROBE: OnceLock<Option<Mutex<X11Probe>>> = OnceLock::new();
    let probe_mutex = PROBE
        .get_or_init(|| {
            std::env::var_os("DISPLAY")?;
            unsafe {
                let lib_x11 =
                    libc::dlopen(c"libX11.so.6".as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
                if lib_x11.is_null() {
                    return None;
                }
                let lib_xfixes = libc::dlopen(
                    c"libXfixes.so.3".as_ptr(),
                    libc::RTLD_LAZY | libc::RTLD_LOCAL,
                );
                if lib_xfixes.is_null() {
                    return None;
                }
                let open_sym = libc::dlsym(lib_x11, c"XOpenDisplay".as_ptr());
                let free_sym = libc::dlsym(lib_x11, c"XFree".as_ptr());
                let focus_sym = libc::dlsym(lib_x11, c"XGetInputFocus".as_ptr());
                let err_sym = libc::dlsym(lib_x11, c"XSetErrorHandler".as_ptr());
                let cursor_sym = libc::dlsym(lib_xfixes, c"XFixesGetCursorImage".as_ptr());
                if open_sym.is_null() || free_sym.is_null() || cursor_sym.is_null() {
                    return None;
                }
                if !err_sym.is_null() {
                    let set_err: XSetErrorHandlerFn = std::mem::transmute(err_sym);
                    set_err(Some(ignore_x11_error));
                }
                let x_open: XOpenDisplayFn = std::mem::transmute(open_sym);
                let x_free: XFreeFn = std::mem::transmute(free_sym);
                let get_input_focus: Option<XGetInputFocusFn> = if focus_sym.is_null() {
                    None
                } else {
                    Some(std::mem::transmute::<*mut c_void, XGetInputFocusFn>(
                        focus_sym,
                    ))
                };
                let get_cursor_image: XFixesGetCursorImageFn = std::mem::transmute(cursor_sym);
                let dpy = x_open(std::ptr::null());
                if dpy.is_null() {
                    return None;
                }
                Some(Mutex::new(X11Probe {
                    dpy,
                    x_free,
                    get_input_focus,
                    get_cursor_image,
                }))
            }
        })
        .as_ref()?;

    let guard = probe_mutex.lock().ok()?;
    unsafe {
        // Under Wayland + XWayland, when a native Wayland window/desktop has focus, XWayland's
        // `XGetInputFocus` reports `None` (0) or `PointerRoot` (1) while `XFixesGetCursorImage`
        // can return a blank 1x1 surface. Never falsely lock the client in Office/Wayland mode!
        if let Some(get_focus) = guard.get_input_focus {
            let mut focus_win: c_ulong = 0;
            let mut revert_to: c_int = 0;
            get_focus(guard.dpy, &mut focus_win, &mut revert_to);
            if focus_win <= 1 {
                return Some(CursorCaptureSnapshot {
                    pointer_locked_or_hidden: false,
                    cursor_visible: true,
                    cursor_confined: false,
                });
            }
        }
        let img = (guard.get_cursor_image)(guard.dpy);
        if img.is_null() {
            return None;
        }
        let w = usize::from((*img).width);
        let h = usize::from((*img).height);
        if (*img).pixels.is_null() || w == 0 || h == 0 || w > 512 || h > 512 {
            (guard.x_free)(img.cast());
            return None;
        }
        let mut any_opaque = false;
        let count = w * h;
        let slice = std::slice::from_raw_parts((*img).pixels, count);
        for &argb in slice {
            if ((argb >> 24) & 0xff) >= 8 {
                any_opaque = true;
                break;
            }
        }
        (guard.x_free)(img.cast());
        Some(CursorCaptureSnapshot {
            pointer_locked_or_hidden: !any_opaque,
            cursor_visible: any_opaque,
            cursor_confined: false,
        })
    }
}
