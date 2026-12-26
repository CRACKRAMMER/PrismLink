//! Each client numbers its own pads from zero. Only the injector sees host slots.
use super::ControlArbiter;
use crate::{GamepadInjector, HostError};
use prismlink_media_common::{GamepadHapticsEvent, GamepadKind, GamepadState};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

struct Pad {
    owner: u64,
    local: u8,
    device: Arc<dyn GamepadInjector>,
    rumble: Option<GamepadHapticsEvent>,
    state: GamepadState,
}

#[derive(Default)]
pub(super) struct Gamepads {
    disabled: bool,
    // Native UDP may beat the TCP attach, or arrive while all host slots are occupied.
    // At most four snapshots per registered controller. Active pads keep state inline.
    pending: HashMap<(u64, u8), GamepadState>,
    // A reliable unplug closes this local slot to late UDP until the next attach.
    detached: HashSet<(u64, u8)>,
    slots: [Option<Pad>; 4],
}

impl Gamepads {
    fn find(&self, owner: u64, local: u8) -> Option<usize> {
        self.slots.iter().position(|s| {
            s.as_ref()
                .is_some_and(|p| (p.owner, p.local) == (owner, local))
        })
    }

    fn release(&mut self, predicate: impl Fn(u64, u8) -> bool) {
        self.pending.retain(|&(id, slot), _| !predicate(id, slot));
        for (slot, entry) in self.slots.iter_mut().enumerate() {
            if entry.as_ref().is_some_and(|p| predicate(p.owner, p.local))
                && let Some(pad) = entry.take()
            {
                let _ = pad
                    .device
                    .update_state(slot as u8, &GamepadState::default());
                let _ = pad.device.detach(slot as u8);
            }
        }
    }

    // The driver exposes a single queue. Keep the most recent motor state
    // per pad until the owning connection polls it.
    fn drain_feedback(&mut self, device: &Arc<dyn GamepadInjector>) {
        for mut event in device.poll_haptics() {
            if let Some(Some(pad)) = self.slots.get_mut(event.slot as usize)
                && Arc::ptr_eq(&pad.device, device)
            {
                event.slot = pad.local;
                pad.rumble = Some(event);
            }
        }
    }
}

impl ControlArbiter {
    fn can_use_pad(&self, id: u64) -> bool {
        self.is_controller(id)
            && self
                .base_permissions_of(id)
                .is_some_and(|p| p.can_gamepad())
    }

    pub(crate) fn enable_gamepads(&self, enabled: bool) {
        let mut pool = self.gamepads.lock().unwrap();
        pool.disabled = !enabled;
        if !enabled {
            pool.release(|_, _| true);
        }
    }

    pub(crate) fn attach_pad(
        &self,
        id: u64,
        local: u8,
        kind: GamepadKind,
        device: &Arc<dyn GamepadInjector>,
    ) -> Result<(), HostError> {
        let mut pool = self.gamepads.lock().unwrap();
        if local >= 4 || pool.disabled || !self.can_use_pad(id) {
            return Err(HostError::Input("gamepad unavailable for session".into()));
        }
        if pool.find(id, local).is_some() {
            return Ok(());
        }
        pool.detached.remove(&(id, local));
        let slots = &pool.slots[..device.max_slots().min(4) as usize];
        let host_slot = if slots.get(local as usize).is_some_and(Option::is_none) {
            local as usize
        } else {
            slots
                .iter()
                .position(Option::is_none)
                .ok_or_else(|| HostError::Input("all gamepad slots are occupied".into()))?
        };
        // Discard any feedback left over from the previous owner of this slot.
        pool.drain_feedback(device);
        device.attach(host_slot as u8, kind)?;
        let pending = pool.pending.remove(&(id, local));
        if let Some(state) = pending {
            let _ = device.update_state(host_slot as u8, &state);
        }
        pool.slots[host_slot] = Some(Pad {
            state: pending.unwrap_or_default(),
            owner: id,
            local,
            device: device.clone(),
            rumble: None,
        });
        Ok(())
    }

    pub(crate) fn update_pad(&self, id: u64, local: u8, update: impl FnOnce(&mut GamepadState)) {
        let mut pool = self.gamepads.lock().unwrap();
        if local >= 4 || pool.disabled {
            return;
        }
        if let Some(pos) = pool.find(id, local)
            && let Some(pad) = &mut pool.slots[pos]
        {
            update(&mut pad.state);
            let _ = pad.device.update_state(pos as u8, &pad.state);
        } else if !pool.detached.contains(&(id, local)) && self.can_use_pad(id) {
            update(pool.pending.entry((id, local)).or_default());
        }
    }

    pub(crate) fn detach_pad(&self, id: u64, local: u8) {
        let mut pool = self.gamepads.lock().unwrap();
        pool.release(|owner, slot| owner == id && slot == local);
        if local < 4 && self.base_permissions_of(id).is_some() {
            pool.detached.insert((id, local));
        }
    }

    pub(super) fn unregister_pads(&self, id: u64) {
        let mut pool = self.gamepads.lock().unwrap();
        pool.release(|owner, _| owner == id);
        pool.detached.retain(|&(owner, _)| owner != id);
    }

    pub(crate) fn release_pads(&self, id: u64) {
        self.gamepads
            .lock()
            .unwrap()
            .release(|owner, _| owner == id);
    }

    pub(super) fn release_inactive_pads(&self) {
        self.gamepads
            .lock()
            .unwrap()
            .release(|owner, _| !self.can_use_pad(owner));
    }

    pub(crate) fn attached_pad_count(&self, id: u64) -> u8 {
        let pool = self.gamepads.lock().unwrap();
        pool.slots
            .iter()
            .flatten()
            .filter(|pad| pad.owner == id)
            .count() as u8
    }

    pub(crate) fn pad_feedback(
        &self,
        id: u64,
        device: &Arc<dyn GamepadInjector>,
    ) -> Vec<GamepadHapticsEvent> {
        let mut pool = self.gamepads.lock().unwrap();
        if !pool.slots.iter().flatten().any(|pad| pad.owner == id) {
            return Vec::new();
        }
        pool.drain_feedback(device);
        pool.slots
            .iter_mut()
            .flatten()
            .filter(|pad| pad.owner == id)
            .filter_map(|pad| pad.rumble.take())
            .collect()
    }
}
