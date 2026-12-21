//! Cross-platform pure-math display rotation transform matrix and Linux Multi-Touch Protocol B
//! (`ABS_MT_SLOT` / `ABS_MT_TRACKING_ID` / `ABS_MT_POSITION_X` / `ABS_MT_POSITION_Y`) state machine.

use std::collections::HashMap;

pub const EV_KEY: u16 = 0x01;
pub const EV_ABS: u16 = 0x03;

pub const ABS_MAX: i32 = 65_535;
pub const ABS_MT_SLOT: u16 = 0x2f;
pub const ABS_MT_POSITION_X: u16 = 0x35;
pub const ABS_MT_POSITION_Y: u16 = 0x36;
pub const ABS_MT_TRACKING_ID: u16 = 0x39;
pub const BTN_TOUCH: u16 = 0x14a;

pub const MAX_MT_SLOTS: usize = 10;

/// Clockwise screen rotation angle (0° / 90° / 180° / 270°) matching Android `Surface.ROTATION_*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DisplayRotation {
    #[default]
    Deg0,
    Deg90,
    Deg180,
    Deg270,
}

impl DisplayRotation {
    pub fn from_degrees(degrees: u16) -> Self {
        match degrees % 360 {
            90 => Self::Deg90,
            180 => Self::Deg180,
            270 => Self::Deg270,
            _ => Self::Deg0,
        }
    }

    pub fn from_surface_rotation(rot: u8) -> Self {
        match rot % 4 {
            1 => Self::Deg90,
            2 => Self::Deg180,
            3 => Self::Deg270,
            _ => Self::Deg0,
        }
    }

    /// Transform normalized viewport coordinates `(nx, ny) in [0, 1]^2` into physical touch
    /// sensor space accounting for display rotation (forms an exact $C_4$ rotation group).
    pub fn transform_norm(self, nx: f32, ny: f32) -> (f32, f32) {
        let x = if nx.is_finite() {
            nx.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let y = if ny.is_finite() {
            ny.clamp(0.0, 1.0)
        } else {
            0.0
        };
        match self {
            Self::Deg0 => (x, y),
            Self::Deg90 => (1.0 - y, x),
            Self::Deg180 => (1.0 - x, 1.0 - y),
            Self::Deg270 => (y, 1.0 - x),
        }
    }

    /// Transform relative pointer motion `(dx, dy)` into physical display orientation.
    pub fn transform_rel_delta(self, dx: f32, dy: f32) -> (f32, f32) {
        let x = if dx.is_finite() { dx } else { 0.0 };
        let y = if dy.is_finite() { dy } else { 0.0 };
        match self {
            Self::Deg0 => (x, y),
            Self::Deg90 => (-y, x),
            Self::Deg180 => (-x, -y),
            Self::Deg270 => (y, -x),
        }
    }
}

pub fn norm_to_uinput_abs(norm: f32) -> i32 {
    if !norm.is_finite() {
        return 0;
    }
    (norm.clamp(0.0, 1.0) * (ABS_MAX as f32)).round() as i32
}

/// Pure Linux Input Multi-Touch Protocol B slot allocator & event builder (testable on all OSes).
#[derive(Debug, Default)]
pub struct MultiTouchSlotTable {
    pointer_to_slot: HashMap<u32, usize>,
    slots_in_use: [bool; MAX_MT_SLOTS],
    next_tracking_id: i32,
}

impl MultiTouchSlotTable {
    pub fn new() -> Self {
        Self {
            pointer_to_slot: HashMap::new(),
            slots_in_use: [false; MAX_MT_SLOTS],
            next_tracking_id: 1,
        }
    }

    pub fn active_count(&self) -> usize {
        self.pointer_to_slot.len()
    }

    pub fn touch_down(
        &mut self,
        pointer_id: u32,
        norm_x: f32,
        norm_y: f32,
        rotation: DisplayRotation,
    ) -> Vec<(u16, u16, i32)> {
        if self.pointer_to_slot.contains_key(&pointer_id) {
            return self.touch_move(pointer_id, norm_x, norm_y, rotation);
        }
        let Some(slot) = self.slots_in_use.iter().position(|used| !*used) else {
            return Vec::new();
        };
        let was_empty = self.pointer_to_slot.is_empty();
        self.slots_in_use[slot] = true;
        self.pointer_to_slot.insert(pointer_id, slot);
        let tracking_id = self.next_tracking_id;
        // Keep tracking_id strictly inside registered ABS_MT_TRACKING_ID range (1..=65_535).
        self.next_tracking_id = if self.next_tracking_id >= 65_535 {
            1
        } else {
            self.next_tracking_id + 1
        };

        let (tx, ty) = rotation.transform_norm(norm_x, norm_y);
        let mut evs = Vec::with_capacity(5);
        evs.push((EV_ABS, ABS_MT_SLOT, slot as i32));
        evs.push((EV_ABS, ABS_MT_TRACKING_ID, tracking_id));
        evs.push((EV_ABS, ABS_MT_POSITION_X, norm_to_uinput_abs(tx)));
        evs.push((EV_ABS, ABS_MT_POSITION_Y, norm_to_uinput_abs(ty)));
        if was_empty {
            evs.push((EV_KEY, BTN_TOUCH, 1));
        }
        evs
    }

    pub fn touch_move(
        &mut self,
        pointer_id: u32,
        norm_x: f32,
        norm_y: f32,
        rotation: DisplayRotation,
    ) -> Vec<(u16, u16, i32)> {
        let Some(&slot) = self.pointer_to_slot.get(&pointer_id) else {
            return Vec::new();
        };
        let (tx, ty) = rotation.transform_norm(norm_x, norm_y);
        vec![
            (EV_ABS, ABS_MT_SLOT, slot as i32),
            (EV_ABS, ABS_MT_POSITION_X, norm_to_uinput_abs(tx)),
            (EV_ABS, ABS_MT_POSITION_Y, norm_to_uinput_abs(ty)),
        ]
    }

    pub fn touch_up(&mut self, pointer_id: u32) -> Vec<(u16, u16, i32)> {
        let Some(slot) = self.pointer_to_slot.remove(&pointer_id) else {
            return Vec::new();
        };
        self.slots_in_use[slot] = false;
        let mut evs = Vec::with_capacity(3);
        evs.push((EV_ABS, ABS_MT_SLOT, slot as i32));
        evs.push((EV_ABS, ABS_MT_TRACKING_ID, -1));
        if self.pointer_to_slot.is_empty() {
            evs.push((EV_KEY, BTN_TOUCH, 0));
        }
        evs
    }

    pub fn release_all(&mut self) -> Vec<(u16, u16, i32)> {
        if self.pointer_to_slot.is_empty() {
            return Vec::new();
        }
        let mut slots: Vec<usize> = self.pointer_to_slot.drain().map(|(_, s)| s).collect();
        slots.sort_unstable();
        let mut evs = Vec::with_capacity(slots.len() * 2 + 1);
        for slot in slots {
            self.slots_in_use[slot] = false;
            evs.push((EV_ABS, ABS_MT_SLOT, slot as i32));
            evs.push((EV_ABS, ABS_MT_TRACKING_ID, -1));
        }
        evs.push((EV_KEY, BTN_TOUCH, 0));
        evs
    }
}
