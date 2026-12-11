use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use prismlink_protocol::proto;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info};

use crate::{InputInjector, SessionPermissions};

/// Default timeout before an unanswered control handoff request automatically denies.
pub const HANDOFF_REQUEST_TIMEOUT: Duration = Duration::from_secs(25);
/// Per-observer cooldown between consecutive control handoff requests (anti-spam).
pub const HANDOFF_REQUEST_COOLDOWN: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlStateSnapshot {
    pub controller_session_id: u64,
    pub controller_name: String,
    pub your_role: proto::ControlRole,
    pub connected_clients: u32,
    pub observer_count: u32,
    pub handoff_available: bool,
    pub pending_handoff_request_id: u64,
    pub pending_requester_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingHandoffNotice {
    pub request_id: u64,
    pub requester_session_id: u64,
    pub requester_name: String,
    pub reason: String,
    pub timeout_secs: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandoffResultNotice {
    pub request_id: u64,
    pub approved: bool,
    pub new_controller_session_id: u64,
    pub new_controller_name: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub enum ControlArbiterEvent {
    StateChanged(ControlStateSnapshot),
    HandoffRequested(PendingHandoffNotice),
    HandoffResolved(HandoffResultNotice),
    BecameController,
    BecameObserver,
}

struct ParticipantRecord {
    session_id: u64,
    client_name: String,
    base_permissions: SessionPermissions,
    #[allow(dead_code)]
    is_webrtc: bool,
    joined_seq: u64,
    perms_tx: watch::Sender<SessionPermissions>,
    event_tx: mpsc::UnboundedSender<ControlArbiterEvent>,
    last_handoff_req_at: Option<Instant>,
}

struct PendingHandoff {
    request_id: u64,
    requester_session_id: u64,
    requester_name: String,
    target_controller_id: u64,
    expires_at: Instant,
}

struct ArbiterInner {
    participants: HashMap<u64, ParticipantRecord>,
    pending_handoff: Option<PendingHandoff>,
    next_join_seq: u64,
    next_request_id: u64,
}

/// Authoritative single-controller arbiter shared across Native UDP sessions, WebRTC peers,
/// and `/admin` HTTP controls.
///
/// The 1kHz input hot path checks `is_controller(session_id)` via a single lock-free `AtomicU64`
/// load (`0` = vacant). Every controller revocation or handoff atomically updates the atomic owner
/// and releases all held host keyboard keys, modifiers, and mouse buttons.
pub struct ControlArbiter {
    controller_session_id: AtomicU64,
    input: Arc<dyn InputInjector>,
    inner: Mutex<ArbiterInner>,
}

impl ControlArbiter {
    pub fn new(input: Arc<dyn InputInjector>) -> Self {
        Self {
            controller_session_id: AtomicU64::new(0),
            input,
            inner: Mutex::new(ArbiterInner {
                participants: HashMap::new(),
                pending_handoff: None,
                next_join_seq: 1,
                next_request_id: 1,
            }),
        }
    }

    /// Lock-free hot-path check for the 1kHz input loop.
    #[inline]
    pub fn is_controller(&self, session_id: u64) -> bool {
        session_id != 0 && self.controller_session_id.load(Ordering::Acquire) == session_id
    }

    /// Current controller session ID (`0` when vacant).
    #[inline]
    pub fn current_controller_id(&self) -> u64 {
        self.controller_session_id.load(Ordering::Acquire)
    }

    /// Total number of registered sessions (native + WebRTC).
    pub fn participant_count(&self) -> usize {
        self.inner.lock().unwrap().participants.len()
    }

    fn compute_effective(base: SessionPermissions, is_controller: bool) -> SessionPermissions {
        let mut eff = base;
        if !is_controller {
            eff.view_only = true;
        }
        eff
    }

    fn snapshot_for(
        inner: &ArbiterInner,
        controller_sid: u64,
        recipient_sid: u64,
        allow_handoff: bool,
    ) -> ControlStateSnapshot {
        let controller_name = if controller_sid != 0 {
            inner
                .participants
                .get(&controller_sid)
                .map(|p| p.client_name.clone())
                .unwrap_or_default()
        } else {
            String::new()
        };
        let connected_clients = inner.participants.len() as u32;
        let has_controller =
            controller_sid != 0 && inner.participants.contains_key(&controller_sid);
        let observer_count = if has_controller {
            connected_clients.saturating_sub(1)
        } else {
            connected_clients
        };
        let recipient_base_view_only = inner
            .participants
            .get(&recipient_sid)
            .map(|p| p.base_permissions.view_only)
            .unwrap_or(true);
        let your_role = if has_controller && recipient_sid == controller_sid {
            proto::ControlRole::Controller
        } else {
            proto::ControlRole::Observer
        };
        // Claiming a vacant seat is always allowed for eligible non-view-only sessions;
        // requesting handoff from an active controller obeys `allow_handoff`.
        let handoff_available = !recipient_base_view_only
            && (!has_controller || (allow_handoff && recipient_sid != controller_sid));
        let (pending_handoff_request_id, pending_requester_name) = match &inner.pending_handoff {
            Some(p) if Instant::now() < p.expires_at => (p.request_id, p.requester_name.clone()),
            _ => (0, String::new()),
        };
        ControlStateSnapshot {
            controller_session_id: if has_controller { controller_sid } else { 0 },
            controller_name,
            your_role,
            connected_clients,
            observer_count,
            handoff_available,
            pending_handoff_request_id,
            pending_requester_name,
        }
    }

    fn broadcast_state_locked(inner: &ArbiterInner, controller_sid: u64, allow_handoff: bool) {
        for (&sid, p) in &inner.participants {
            let snap = Self::snapshot_for(inner, controller_sid, sid, allow_handoff);
            let _ = p.event_tx.send(ControlArbiterEvent::StateChanged(snap));
        }
    }

    /// Register a newly authenticated session. The first eligible (`!view_only`) session claims
    /// control immediately; subsequent sessions join as observers (`effective.view_only = true`).
    pub fn register(
        &self,
        session_id: u64,
        client_name: String,
        base_permissions: SessionPermissions,
        is_webrtc: bool,
        perms_tx: watch::Sender<SessionPermissions>,
        allow_handoff: bool,
    ) -> (
        SessionPermissions,
        ControlStateSnapshot,
        mpsc::UnboundedReceiver<ControlArbiterEvent>,
    ) {
        let (event_tx, event_rx) = mpsc::unbounded_channel();
        let mut inner = self.inner.lock().unwrap();
        let seq = inner.next_join_seq;
        inner.next_join_seq = inner.next_join_seq.wrapping_add(1).max(1);

        let mut controller_sid = self.controller_session_id.load(Ordering::Acquire);
        if controller_sid == 0 && !base_permissions.view_only && session_id != 0 {
            self.controller_session_id
                .store(session_id, Ordering::Release);
            controller_sid = session_id;
            info!(
                session_id = format_args!("0x{session_id:016x}"),
                client = %client_name,
                is_webrtc,
                "Session acquired initial host control seat"
            );
        }

        let effective = Self::compute_effective(base_permissions, controller_sid == session_id);
        let _ = perms_tx.send(effective);

        inner.participants.insert(
            session_id,
            ParticipantRecord {
                session_id,
                client_name,
                base_permissions,
                is_webrtc,
                joined_seq: seq,
                perms_tx,
                event_tx,
                last_handoff_req_at: None,
            },
        );

        let my_snapshot = Self::snapshot_for(&inner, controller_sid, session_id, allow_handoff);
        Self::broadcast_state_locked(&inner, controller_sid, allow_handoff);
        (effective, my_snapshot, event_rx)
    }

    /// Unregister a disconnecting session. Returns `true` if this session held the controller seat.
    pub fn unregister(&self, session_id: u64, auto_promote: bool, allow_handoff: bool) -> bool {
        let (was_controller, release_inputs) = {
            let mut inner = self.inner.lock().unwrap();
            inner.participants.remove(&session_id);

            // Cancel any pending handoff involving the disconnecting session.
            let cancelled = inner
                .pending_handoff
                .as_ref()
                .is_some_and(|p| {
                    p.requester_session_id == session_id || p.target_controller_id == session_id
                })
                .then(|| inner.pending_handoff.take())
                .flatten();

            let mut controller_sid = self.controller_session_id.load(Ordering::Acquire);
            let was_ctrl = controller_sid == session_id && session_id != 0;
            if was_ctrl {
                controller_sid = 0;
                if auto_promote {
                    let next_ctrl = inner
                        .participants
                        .values()
                        .filter(|p| !p.base_permissions.view_only)
                        .min_by_key(|p| p.joined_seq)
                        .map(|p| p.session_id);
                    if let Some(new_sid) = next_ctrl {
                        controller_sid = new_sid;
                        if let Some(p) = inner.participants.get(&new_sid) {
                            let eff = Self::compute_effective(p.base_permissions, true);
                            let _ = p.perms_tx.send(eff);
                            let _ = p.event_tx.send(ControlArbiterEvent::BecameController);
                            info!(
                                new_controller = format_args!("0x{new_sid:016x}"),
                                client = %p.client_name,
                                "Auto-promoted earliest eligible observer to controller on disconnect"
                            );
                        }
                    }
                }
                self.controller_session_id
                    .store(controller_sid, Ordering::Release);
            }

            if let Some(p) = cancelled {
                let ctrl_name = inner
                    .participants
                    .get(&controller_sid)
                    .map(|r| r.client_name.clone())
                    .unwrap_or_default();
                let notice = HandoffResultNotice {
                    request_id: p.request_id,
                    approved: false,
                    new_controller_session_id: controller_sid,
                    new_controller_name: ctrl_name,
                    reason: "peer disconnected".to_owned(),
                };
                if let Some(req) = inner.participants.get(&p.requester_session_id) {
                    let _ = req
                        .event_tx
                        .send(ControlArbiterEvent::HandoffResolved(notice.clone()));
                }
                if let Some(tgt) = inner.participants.get(&p.target_controller_id) {
                    let _ = tgt
                        .event_tx
                        .send(ControlArbiterEvent::HandoffResolved(notice));
                }
            }

            Self::broadcast_state_locked(&inner, controller_sid, allow_handoff);
            (was_ctrl, was_ctrl)
        };

        if release_inputs && let Err(e) = self.input.release_all_inputs() {
            debug!(error = %e, "release_all_inputs on controller disconnect failed");
        }
        was_controller
    }

    /// Update a session's base permissions (e.g. from `/admin` live toggle).
    pub fn update_base_permissions(
        &self,
        session_id: u64,
        new_base: SessionPermissions,
        auto_promote: bool,
        allow_handoff: bool,
    ) {
        let need_input_release = {
            let mut inner = self.inner.lock().unwrap();
            let mut controller_sid = self.controller_session_id.load(Ordering::Acquire);
            let mut demoted_ctrl = false;

            if let Some(rec) = inner.participants.get_mut(&session_id) {
                rec.base_permissions = new_base;
                if new_base.view_only && controller_sid == session_id {
                    demoted_ctrl = true;
                    controller_sid = 0;
                    let _ = rec.event_tx.send(ControlArbiterEvent::BecameObserver);
                } else if !new_base.view_only && controller_sid == 0 && session_id != 0 {
                    controller_sid = session_id;
                    let _ = rec.event_tx.send(ControlArbiterEvent::BecameController);
                }
            } else {
                return;
            }

            if demoted_ctrl && auto_promote {
                let next_ctrl = inner
                    .participants
                    .values()
                    .filter(|p| !p.base_permissions.view_only)
                    .min_by_key(|p| p.joined_seq)
                    .map(|p| p.session_id);
                if let Some(new_sid) = next_ctrl {
                    controller_sid = new_sid;
                    if let Some(p) = inner.participants.get(&new_sid) {
                        let eff = Self::compute_effective(p.base_permissions, true);
                        let _ = p.perms_tx.send(eff);
                        let _ = p.event_tx.send(ControlArbiterEvent::BecameController);
                    }
                }
            }

            self.controller_session_id
                .store(controller_sid, Ordering::Release);
            if let Some(rec) = inner.participants.get(&session_id) {
                let eff =
                    Self::compute_effective(rec.base_permissions, controller_sid == session_id);
                let _ = rec.perms_tx.send(eff);
            }
            Self::broadcast_state_locked(&inner, controller_sid, allow_handoff);
            demoted_ctrl
        };

        if need_input_release {
            let _ = self.input.release_all_inputs();
        }
    }

    /// Observer requests control (either immediate claim when vacant, or 25s approval request
    /// forwarded to the active controller).
    pub fn request_handoff(
        self: &Arc<Self>,
        requester_sid: u64,
        reason: String,
        allow_handoff: bool,
    ) -> Result<u64, String> {
        let spawn_timer_for: Option<u64>;
        let result: Result<u64, String> = {
            let mut inner = self.inner.lock().unwrap();
            let now = Instant::now();
            // Purge any expired pending handoff before validating.
            if inner
                .pending_handoff
                .as_ref()
                .is_some_and(|p| now >= p.expires_at)
            {
                inner.pending_handoff = None;
            }

            let Some(req_rec) = inner.participants.get(&requester_sid) else {
                return Err("session not registered".to_owned());
            };
            let req_name = req_rec.client_name.clone();
            let req_base = req_rec.base_permissions;
            let last_req = req_rec.last_handoff_req_at;

            if req_base.view_only {
                let notice = HandoffResultNotice {
                    request_id: 0,
                    approved: false,
                    new_controller_session_id: self.controller_session_id.load(Ordering::Acquire),
                    new_controller_name: String::new(),
                    reason: "view-only sessions cannot request control".to_owned(),
                };
                let _ = req_rec
                    .event_tx
                    .send(ControlArbiterEvent::HandoffResolved(notice));
                return Err("view-only session".to_owned());
            }

            let controller_sid = self.controller_session_id.load(Ordering::Acquire);
            if controller_sid == requester_sid {
                let notice = HandoffResultNotice {
                    request_id: 0,
                    approved: true,
                    new_controller_session_id: requester_sid,
                    new_controller_name: req_name,
                    reason: "already controller".to_owned(),
                };
                let _ = req_rec
                    .event_tx
                    .send(ControlArbiterEvent::HandoffResolved(notice));
                return Ok(0);
            }

            // Vacant control seat -> immediate claim without approval!
            if controller_sid == 0 || !inner.participants.contains_key(&controller_sid) {
                self.controller_session_id
                    .store(requester_sid, Ordering::Release);
                let eff = Self::compute_effective(req_base, true);
                if let Some(p) = inner.participants.get(&requester_sid) {
                    let _ = p.perms_tx.send(eff);
                    let _ = p.event_tx.send(ControlArbiterEvent::BecameController);
                }
                let notice = HandoffResultNotice {
                    request_id: 0,
                    approved: true,
                    new_controller_session_id: requester_sid,
                    new_controller_name: req_name.clone(),
                    reason: "claimed vacant control seat".to_owned(),
                };
                for p in inner.participants.values() {
                    let _ = p
                        .event_tx
                        .send(ControlArbiterEvent::HandoffResolved(notice.clone()));
                }
                Self::broadcast_state_locked(&inner, requester_sid, allow_handoff);
                info!(
                    session_id = format_args!("0x{requester_sid:016x}"),
                    client = %req_name,
                    "Observer immediately claimed vacant control seat"
                );
                return Ok(0);
            }

            if !allow_handoff {
                let ctrl_name = inner
                    .participants
                    .get(&controller_sid)
                    .map(|p| p.client_name.clone())
                    .unwrap_or_default();
                let notice = HandoffResultNotice {
                    request_id: 0,
                    approved: false,
                    new_controller_session_id: controller_sid,
                    new_controller_name: ctrl_name,
                    reason: "control handoff disabled by host policy".to_owned(),
                };
                let _ = req_rec
                    .event_tx
                    .send(ControlArbiterEvent::HandoffResolved(notice));
                return Err("control handoff disabled by host policy".to_owned());
            }

            if last_req.is_some_and(|t| now.saturating_duration_since(t) < HANDOFF_REQUEST_COOLDOWN)
            {
                let ctrl_name = inner
                    .participants
                    .get(&controller_sid)
                    .map(|p| p.client_name.clone())
                    .unwrap_or_default();
                let notice = HandoffResultNotice {
                    request_id: 0,
                    approved: false,
                    new_controller_session_id: controller_sid,
                    new_controller_name: ctrl_name,
                    reason: "please wait a few seconds before requesting control again".to_owned(),
                };
                let _ = req_rec
                    .event_tx
                    .send(ControlArbiterEvent::HandoffResolved(notice));
                return Err("cooldown active".to_owned());
            }

            if inner.pending_handoff.is_some() {
                let ctrl_name = inner
                    .participants
                    .get(&controller_sid)
                    .map(|p| p.client_name.clone())
                    .unwrap_or_default();
                let notice = HandoffResultNotice {
                    request_id: 0,
                    approved: false,
                    new_controller_session_id: controller_sid,
                    new_controller_name: ctrl_name,
                    reason: "another control request is already pending".to_owned(),
                };
                let _ = req_rec
                    .event_tx
                    .send(ControlArbiterEvent::HandoffResolved(notice));
                return Err("another handoff request pending".to_owned());
            }

            let req_id = inner.next_request_id;
            inner.next_request_id = inner.next_request_id.wrapping_add(1).max(1);
            if let Some(rec) = inner.participants.get_mut(&requester_sid) {
                rec.last_handoff_req_at = Some(now);
            }
            inner.pending_handoff = Some(PendingHandoff {
                request_id: req_id,
                requester_session_id: requester_sid,
                requester_name: req_name.clone(),
                target_controller_id: controller_sid,
                expires_at: now + HANDOFF_REQUEST_TIMEOUT,
            });
            let notice = PendingHandoffNotice {
                request_id: req_id,
                requester_session_id: requester_sid,
                requester_name: req_name,
                reason: reason.chars().take(160).collect(),
                timeout_secs: HANDOFF_REQUEST_TIMEOUT.as_secs() as u32,
            };
            if let Some(ctrl) = inner.participants.get(&controller_sid) {
                let _ = ctrl
                    .event_tx
                    .send(ControlArbiterEvent::HandoffRequested(notice));
            }
            Self::broadcast_state_locked(&inner, controller_sid, allow_handoff);
            spawn_timer_for = Some(req_id);
            Ok(req_id)
        };

        if let Some(req_id) = spawn_timer_for
            && let Ok(rt) = tokio::runtime::Handle::try_current()
        {
            let this = self.clone();
            rt.spawn(async move {
                tokio::time::sleep(HANDOFF_REQUEST_TIMEOUT).await;
                this.expire_handoff_if_pending(req_id, allow_handoff);
            });
        }
        result
    }

    pub fn expire_handoff_if_pending(&self, request_id: u64, allow_handoff: bool) {
        let mut inner = self.inner.lock().unwrap();
        let is_match = inner
            .pending_handoff
            .as_ref()
            .is_some_and(|p| p.request_id == request_id);
        if !is_match {
            return;
        }
        let Some(pending) = inner.pending_handoff.take() else {
            return;
        };
        let controller_sid = self.controller_session_id.load(Ordering::Acquire);
        let ctrl_name = inner
            .participants
            .get(&controller_sid)
            .map(|p| p.client_name.clone())
            .unwrap_or_default();
        let notice = HandoffResultNotice {
            request_id: pending.request_id,
            approved: false,
            new_controller_session_id: controller_sid,
            new_controller_name: ctrl_name,
            reason: "request timed out".to_owned(),
        };
        if let Some(req) = inner.participants.get(&pending.requester_session_id) {
            let _ = req
                .event_tx
                .send(ControlArbiterEvent::HandoffResolved(notice.clone()));
        }
        if let Some(ctrl) = inner.participants.get(&pending.target_controller_id) {
            let _ = ctrl
                .event_tx
                .send(ControlArbiterEvent::HandoffResolved(notice));
        }
        Self::broadcast_state_locked(&inner, controller_sid, allow_handoff);
    }

    /// Active controller approves or denies a pending handoff request.
    pub fn respond_handoff(
        &self,
        controller_sid: u64,
        request_id: u64,
        approve: bool,
        reason: String,
        allow_handoff: bool,
    ) -> Result<(), String> {
        let (res, need_input_release) = {
            let mut inner = self.inner.lock().unwrap();
            let active_ctrl = self.controller_session_id.load(Ordering::Acquire);
            if active_ctrl == 0 || active_ctrl != controller_sid {
                return Err("only the active controller can respond to handoff requests".to_owned());
            }
            let valid = inner.pending_handoff.as_ref().is_some_and(|p| {
                p.request_id == request_id && p.target_controller_id == controller_sid
            });
            if !valid {
                return Err("no matching pending handoff request".to_owned());
            }
            let pending = inner.pending_handoff.take().unwrap();
            if approve {
                let Some(req_base) = inner
                    .participants
                    .get(&pending.requester_session_id)
                    .map(|p| p.base_permissions)
                else {
                    Self::broadcast_state_locked(&inner, active_ctrl, allow_handoff);
                    return Err("requester already disconnected".to_owned());
                };
                if req_base.view_only {
                    Self::broadcast_state_locked(&inner, active_ctrl, allow_handoff);
                    return Err("requester is view-only".to_owned());
                }
                let new_ctrl = pending.requester_session_id;
                self.controller_session_id
                    .store(new_ctrl, Ordering::Release);

                // Demote previous controller while preserving its base permissions.
                if let Some(old_rec) = inner.participants.get(&controller_sid) {
                    let eff_old = Self::compute_effective(old_rec.base_permissions, false);
                    let _ = old_rec.perms_tx.send(eff_old);
                    let _ = old_rec.event_tx.send(ControlArbiterEvent::BecameObserver);
                }
                // Promote requester to controller.
                if let Some(new_rec) = inner.participants.get(&new_ctrl) {
                    let eff_new = Self::compute_effective(new_rec.base_permissions, true);
                    let _ = new_rec.perms_tx.send(eff_new);
                    let _ = new_rec.event_tx.send(ControlArbiterEvent::BecameController);
                }
                let notice = HandoffResultNotice {
                    request_id: pending.request_id,
                    approved: true,
                    new_controller_session_id: new_ctrl,
                    new_controller_name: pending.requester_name.clone(),
                    reason: if reason.trim().is_empty() {
                        "approved".to_owned()
                    } else {
                        reason
                    },
                };
                for p in inner.participants.values() {
                    let _ = p
                        .event_tx
                        .send(ControlArbiterEvent::HandoffResolved(notice.clone()));
                }
                Self::broadcast_state_locked(&inner, new_ctrl, allow_handoff);
                info!(
                    old_controller = format_args!("0x{controller_sid:016x}"),
                    new_controller = format_args!("0x{new_ctrl:016x}"),
                    new_name = %pending.requester_name,
                    "Control handoff approved and switched atomically"
                );
                (Ok(()), true)
            } else {
                let ctrl_name = inner
                    .participants
                    .get(&active_ctrl)
                    .map(|p| p.client_name.clone())
                    .unwrap_or_default();
                let notice = HandoffResultNotice {
                    request_id: pending.request_id,
                    approved: false,
                    new_controller_session_id: active_ctrl,
                    new_controller_name: ctrl_name,
                    reason: if reason.trim().is_empty() {
                        "denied by controller".to_owned()
                    } else {
                        reason
                    },
                };
                if let Some(req) = inner.participants.get(&pending.requester_session_id) {
                    let _ = req
                        .event_tx
                        .send(ControlArbiterEvent::HandoffResolved(notice.clone()));
                }
                if let Some(ctrl) = inner.participants.get(&active_ctrl) {
                    let _ = ctrl
                        .event_tx
                        .send(ControlArbiterEvent::HandoffResolved(notice));
                }
                Self::broadcast_state_locked(&inner, active_ctrl, allow_handoff);
                (Ok(()), false)
            }
        };

        if need_input_release && let Err(e) = self.input.release_all_inputs() {
            debug!(error = %e, "release_all_inputs on control handoff failed");
        }
        res
    }

    /// Active controller voluntarily releases control, leaving the seat vacant.
    pub fn release_control(&self, controller_sid: u64, allow_handoff: bool) -> bool {
        let released = {
            let mut inner = self.inner.lock().unwrap();
            let active_ctrl = self.controller_session_id.load(Ordering::Acquire);
            if active_ctrl == 0 || active_ctrl != controller_sid {
                return false;
            }
            self.controller_session_id.store(0, Ordering::Release);
            if let Some(pending) = inner.pending_handoff.take() {
                let notice = HandoffResultNotice {
                    request_id: pending.request_id,
                    approved: false,
                    new_controller_session_id: 0,
                    new_controller_name: String::new(),
                    reason: "controller released control; seat is now vacant".to_owned(),
                };
                if let Some(req) = inner.participants.get(&pending.requester_session_id) {
                    let _ = req
                        .event_tx
                        .send(ControlArbiterEvent::HandoffResolved(notice));
                }
            }
            if let Some(old_rec) = inner.participants.get(&controller_sid) {
                let eff = Self::compute_effective(old_rec.base_permissions, false);
                let _ = old_rec.perms_tx.send(eff);
                let _ = old_rec.event_tx.send(ControlArbiterEvent::BecameObserver);
            }
            Self::broadcast_state_locked(&inner, 0, allow_handoff);
            true
        };
        if released {
            let _ = self.input.release_all_inputs();
        }
        released
    }

    /// Authoritative `/admin` override: transfer control immediately to `target_sid`.
    pub fn admin_grant_control(&self, target_sid: u64, allow_handoff: bool) -> Result<(), String> {
        let need_input_release = {
            let mut inner = self.inner.lock().unwrap();
            if !inner.participants.contains_key(&target_sid) {
                return Err("session not found".to_owned());
            }
            let old_ctrl = self.controller_session_id.load(Ordering::Acquire);
            if old_ctrl == target_sid {
                return Ok(());
            }

            if let Some(pending) = inner.pending_handoff.take() {
                let target_name = inner
                    .participants
                    .get(&target_sid)
                    .map(|p| p.client_name.clone())
                    .unwrap_or_default();
                let notice = HandoffResultNotice {
                    request_id: pending.request_id,
                    approved: pending.requester_session_id == target_sid,
                    new_controller_session_id: target_sid,
                    new_controller_name: target_name,
                    reason: "overridden by host admin".to_owned(),
                };
                if let Some(req) = inner.participants.get(&pending.requester_session_id) {
                    let _ = req
                        .event_tx
                        .send(ControlArbiterEvent::HandoffResolved(notice));
                }
            }

            self.controller_session_id
                .store(target_sid, Ordering::Release);

            if old_ctrl != 0
                && let Some(old_rec) = inner.participants.get(&old_ctrl)
            {
                let eff_old = Self::compute_effective(old_rec.base_permissions, false);
                let _ = old_rec.perms_tx.send(eff_old);
                let _ = old_rec.event_tx.send(ControlArbiterEvent::BecameObserver);
            }

            let target_name = if let Some(target_rec) = inner.participants.get_mut(&target_sid) {
                // Admin explicitly granting control lifts base view_only restriction on this session.
                target_rec.base_permissions.view_only = false;
                let eff = Self::compute_effective(target_rec.base_permissions, true);
                let _ = target_rec.perms_tx.send(eff);
                let _ = target_rec
                    .event_tx
                    .send(ControlArbiterEvent::BecameController);
                target_rec.client_name.clone()
            } else {
                String::new()
            };

            let notice = HandoffResultNotice {
                request_id: 0,
                approved: true,
                new_controller_session_id: target_sid,
                new_controller_name: target_name.clone(),
                reason: "granted by host administrator".to_owned(),
            };
            for p in inner.participants.values() {
                let _ = p
                    .event_tx
                    .send(ControlArbiterEvent::HandoffResolved(notice.clone()));
            }
            Self::broadcast_state_locked(&inner, target_sid, allow_handoff);
            info!(
                old_controller = format_args!("0x{old_ctrl:016x}"),
                new_controller = format_args!("0x{target_sid:016x}"),
                client = %target_name,
                "Host admin transferred control"
            );
            old_ctrl != 0
        };

        if need_input_release {
            let _ = self.input.release_all_inputs();
        }
        Ok(())
    }

    /// Re-broadcast updated state when Host toggles `allow_control_handoff`.
    pub fn broadcast_policy_refresh(&self, allow_handoff: bool) {
        let inner = self.inner.lock().unwrap();
        let ctrl = self.controller_session_id.load(Ordering::Acquire);
        Self::broadcast_state_locked(&inner, ctrl, allow_handoff);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use prismlink_media_common::MouseButton;

    use super::*;
    use crate::HostError;

    #[derive(Default)]
    struct CountingInput {
        keys_released: AtomicUsize,
        buttons_released: AtomicUsize,
    }

    impl InputInjector for CountingInput {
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
        fn release_all_keys(&self) -> Result<(), HostError> {
            self.keys_released.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }
        fn release_all_mouse_buttons(&self) -> Result<(), HostError> {
            self.buttons_released.fetch_add(1, Ordering::AcqRel);
            Ok(())
        }
        fn inject_utf8_text(&self, _t: &str) -> Result<(), HostError> {
            Ok(())
        }
    }

    #[test]
    fn multi_client_arbiter_first_wins_handoff_switches_and_releases_inputs() {
        let input = Arc::new(CountingInput::default());
        let arbiter = Arc::new(ControlArbiter::new(input.clone()));

        let (ptx1, prx1) = watch::channel(SessionPermissions::default());
        let (eff1, snap1, mut ev1) = arbiter.register(
            101,
            "Alice".into(),
            SessionPermissions::default(),
            false,
            ptx1,
            true,
        );
        assert!(!eff1.view_only);
        assert_eq!(snap1.your_role, proto::ControlRole::Controller);
        assert!(arbiter.is_controller(101));

        let (ptx2, prx2) = watch::channel(SessionPermissions::default());
        let (eff2, snap2, mut ev2) = arbiter.register(
            202,
            "Bob".into(),
            SessionPermissions::default(),
            false,
            ptx2,
            true,
        );
        assert!(eff2.view_only);
        assert_eq!(snap2.your_role, proto::ControlRole::Observer);
        assert_eq!(snap2.controller_session_id, 101);
        assert_eq!(snap2.connected_clients, 2);
        assert_eq!(snap2.observer_count, 1);
        assert!(snap2.handoff_available);
        assert!(!arbiter.is_controller(202));

        // Drain initial state events
        while ev1.try_recv().is_ok() {}
        while ev2.try_recv().is_ok() {}

        // Observer requests handoff -> controller receives HandoffRequested
        let req_id = arbiter
            .request_handoff(202, "need to type".into(), true)
            .expect("handoff request must succeed");
        assert!(req_id > 0);
        let got_req = match ev1.try_recv() {
            Ok(ControlArbiterEvent::HandoffRequested(n)) => n,
            other => panic!("expected HandoffRequested for controller, got {other:?}"),
        };
        assert_eq!(got_req.request_id, req_id);
        assert_eq!(got_req.requester_name, "Bob");

        // Cooldown blocks immediate duplicate spam
        assert!(arbiter.request_handoff(202, "spam".into(), true).is_err());

        // Controller approves -> atomic switch + release_all_inputs()
        arbiter
            .respond_handoff(101, req_id, true, "ok".into(), true)
            .expect("approve handoff");
        assert!(arbiter.is_controller(202));
        assert!(!arbiter.is_controller(101));
        assert!(prx1.borrow().view_only);
        assert!(!prx2.borrow().view_only);
        assert_eq!(input.keys_released.load(Ordering::Acquire), 1);
        assert_eq!(input.buttons_released.load(Ordering::Acquire), 1);
    }

    #[test]
    fn controller_disconnect_leaves_vacant_by_default_and_auto_promotes_when_enabled() {
        let input = Arc::new(CountingInput::default());
        let arbiter = Arc::new(ControlArbiter::new(input.clone()));

        let (ptx1, _prx1) = watch::channel(SessionPermissions::default());
        let _ = arbiter.register(
            1,
            "A".into(),
            SessionPermissions::default(),
            false,
            ptx1,
            true,
        );
        let (ptx2, prx2) = watch::channel(SessionPermissions::default());
        let _ = arbiter.register(
            2,
            "B".into(),
            SessionPermissions::default(),
            false,
            ptx2,
            true,
        );

        // Default auto_promote = false -> seat becomes vacant
        assert!(arbiter.unregister(1, false, true));
        assert_eq!(arbiter.current_controller_id(), 0);
        assert!(prx2.borrow().view_only);

        // Observer clicking Take Control claims vacant seat immediately without approval
        let rid = arbiter.request_handoff(2, String::new(), false).unwrap();
        assert_eq!(rid, 0);
        assert!(arbiter.is_controller(2));
        assert!(!prx2.borrow().view_only);

        // With auto_promote = true -> earliest eligible observer promotes automatically
        let (ptx3, prx3) = watch::channel(SessionPermissions::default());
        let _ = arbiter.register(
            3,
            "C".into(),
            SessionPermissions::default(),
            false,
            ptx3,
            true,
        );
        assert!(prx3.borrow().view_only);
        assert!(arbiter.unregister(2, true, true));
        assert!(arbiter.is_controller(3));
        assert!(!prx3.borrow().view_only);
    }

    #[test]
    fn handoff_timeout_defaults_to_deny_and_admin_override_wins() {
        let input = Arc::new(CountingInput::default());
        let arbiter = Arc::new(ControlArbiter::new(input.clone()));

        let (ptx1, _prx1) = watch::channel(SessionPermissions::default());
        let _ = arbiter.register(
            10,
            "A".into(),
            SessionPermissions::default(),
            false,
            ptx1,
            true,
        );
        let (ptx2, prx2) = watch::channel(SessionPermissions::default());
        let _ = arbiter.register(
            20,
            "B".into(),
            SessionPermissions::default(),
            false,
            ptx2,
            true,
        );

        let req_id = arbiter.request_handoff(20, String::new(), true).unwrap();
        arbiter.expire_handoff_if_pending(req_id, true);
        assert!(arbiter.is_controller(10));
        assert!(prx2.borrow().view_only);

        // Admin grant overrides immediately
        arbiter.admin_grant_control(20, true).unwrap();
        assert!(arbiter.is_controller(20));
        assert!(!prx2.borrow().view_only);
        assert_eq!(input.keys_released.load(Ordering::Acquire), 1);
    }
}
