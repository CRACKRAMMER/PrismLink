//! On-demand Media Plane session broker (`MediaSessionBroker`).
//!
//! Architectural invariants:
//! 1. **Zero idle overhead**: while the persistent control plane and collaboration plugins run,
//!    NO screen capture, hardware encoder, virtual display, or audio capture object is constructed.
//! 2. **Strict Per-Peer ACL enforcement**: incoming `OpenMediaSessionRequest` MUST pass
//!    `PerPeerAcl::incoming_remote_control` (`Deny` / `Ask` / `Unattended`).
//! 3. **Deterministic teardown**: `CloseMediaSession` or peer disconnect drops the active
//!    `ActiveMediaSessionHandle`, immediately releasing GPU/capture/audio resources.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use prismlink_plugin_core::{DeviceTrustStore, IncomingRemotePolicy};
use prismlink_protocol::DeviceId;
use prismlink_protocol::proto::{
    MediaDisplayModeProto, OpenMediaSessionRequest, OpenMediaSessionResponse,
    OpenMediaSessionStatus,
};
use serde::{Deserialize, Serialize};
use tokio::sync::{oneshot, watch};

use crate::DaemonError;

pub const DEFAULT_APPROVAL_TIMEOUT: Duration = Duration::from_secs(30);
const MAX_PENDING_APPROVALS_PER_PEER: usize = 4;
const MAX_PENDING_APPROVALS_GLOBAL: usize = 32;
const MAX_ACTIVE_MEDIA_SESSIONS_PER_PEER: usize = 2;
const MAX_ACTIVE_MEDIA_SESSIONS_GLOBAL: usize = 8;

/// Display target mode requested for an on-demand remote-control media session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum MediaDisplayMode {
    Physical,
    Virtual { width: u32, height: u32, dpi: u32 },
}

/// Launch specification passed to the platform `MediaPipelineFactory` only AFTER ACL approval.
#[derive(Debug, Clone)]
pub struct MediaSessionLaunchSpec {
    pub media_session_id: u64,
    pub requester_id: DeviceId,
    pub display_mode: MediaDisplayMode,
    pub notification_key: Option<String>,
    pub target_package: Option<String>,
    pub request_audio: bool,
}

/// Live handle representing an active media capture/encode/UDP session.
/// Dropping this handle MUST release all GPU, encoder, VirtualDisplay, and AudioRecord resources.
pub trait ActiveMediaSessionHandle: Send + Sync {
    fn session_id(&self) -> u64;
    fn host_udp_port(&self) -> u16;
    fn assigned_display_id(&self) -> u32;
    fn audio_degraded(&self) -> bool {
        false
    }
}

/// Lazy factory implemented by each platform Host backend (Linux / Windows / macOS / Android).
#[async_trait]
pub trait MediaPipelineFactory: Send + Sync {
    async fn open_session(
        &self,
        spec: MediaSessionLaunchSpec,
    ) -> Result<Box<dyn ActiveMediaSessionHandle>, DaemonError>;

    /// Report whether the device screen is currently credential-locked (Android lock-screen policy).
    fn is_screen_locked(&self) -> bool {
        false
    }
}

/// Default unavailable factory used on headless/client-only nodes with no Host media backend attached.
pub struct UnavailableMediaFactory;

#[async_trait]
impl MediaPipelineFactory for UnavailableMediaFactory {
    async fn open_session(
        &self,
        _spec: MediaSessionLaunchSpec,
    ) -> Result<Box<dyn ActiveMediaSessionHandle>, DaemonError> {
        Err(DaemonError::Media(
            "remote host media backend is not available on this device".into(),
        ))
    }
}

/// Snapshot of a pending `Ask`-policy remote-control request awaiting local user decision.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingMediaApprovalSnapshot {
    pub request_id: u64,
    pub peer_id: String,
    pub peer_name: String,
    pub display_mode: MediaDisplayMode,
    pub notification_key: Option<String>,
    pub remaining_secs: u64,
}

struct PendingApprovalSlot {
    peer_id: DeviceId,
    snapshot: PendingMediaApprovalSnapshot,
    expires_at: Instant,
    decision_tx: Option<oneshot::Sender<bool>>,
}

struct ActiveSessionEntry {
    peer_id: DeviceId,
    _handle: Box<dyn ActiveMediaSessionHandle>,
}

/// Coordinates on-demand media session authorization, creation, and complete teardown.
pub struct MediaSessionBroker {
    factory: Arc<dyn MediaPipelineFactory>,
    trust_store: Arc<RwLock<DeviceTrustStore>>,
    approval_timeout: Duration,
    next_session_id: AtomicU64,
    next_approval_id: AtomicU64,
    constructed_count: AtomicU64,
    active_sessions: RwLock<HashMap<u64, ActiveSessionEntry>>,
    pending_approvals: Mutex<HashMap<u64, PendingApprovalSlot>>,
}

impl MediaSessionBroker {
    pub fn new(
        factory: Arc<dyn MediaPipelineFactory>,
        trust_store: Arc<RwLock<DeviceTrustStore>>,
    ) -> Self {
        Self::with_timeout(factory, trust_store, DEFAULT_APPROVAL_TIMEOUT)
    }

    pub fn with_timeout(
        factory: Arc<dyn MediaPipelineFactory>,
        trust_store: Arc<RwLock<DeviceTrustStore>>,
        approval_timeout: Duration,
    ) -> Self {
        Self {
            factory,
            trust_store,
            approval_timeout,
            next_session_id: AtomicU64::new(1),
            next_approval_id: AtomicU64::new(1),
            constructed_count: AtomicU64::new(0),
            active_sessions: RwLock::new(HashMap::new()),
            pending_approvals: Mutex::new(HashMap::new()),
        }
    }

    /// Total number of media sessions ever constructed (strictly `0` while idle).
    pub fn constructed_count(&self) -> u64 {
        self.constructed_count.load(Ordering::Acquire)
    }

    /// Currently active media sessions (drops to `0` after `close_session` / disconnect).
    pub fn active_session_count(&self) -> usize {
        self.active_sessions.read().unwrap().len()
    }

    pub fn list_pending_approvals(&self) -> Vec<PendingMediaApprovalSnapshot> {
        let now = Instant::now();
        let mut guard = self.pending_approvals.lock().unwrap();
        guard.retain(|_, slot| now < slot.expires_at);
        guard
            .values()
            .map(|slot| {
                let mut snap = slot.snapshot.clone();
                snap.remaining_secs = slot.expires_at.saturating_duration_since(now).as_secs();
                snap
            })
            .collect()
    }

    /// Resolve a pending `Ask`-policy remote-control request from Desktop/Android UI.
    pub fn resolve_approval(&self, request_id: u64, approved: bool) -> bool {
        let slot = self.pending_approvals.lock().unwrap().remove(&request_id);
        if let Some(mut s) = slot
            && let Some(tx) = s.decision_tx.take()
        {
            return tx.send(approved).is_ok();
        }
        false
    }

    /// Evaluate an inbound `OpenMediaSessionRequest` under `PerPeerAcl` and launch on demand.
    pub async fn handle_open_request(
        &self,
        peer_id: DeviceId,
        peer_name: &str,
        req: OpenMediaSessionRequest,
    ) -> OpenMediaSessionResponse {
        self.handle_open_request_with_liveness(peer_id, peer_name, req, None)
            .await
    }

    /// Evaluate an inbound `OpenMediaSessionRequest` bound to the requesting peer's live control
    /// connection (`peer_shutdown_rx`). If the peer disconnects or is revoked during `Ask` wait
    /// or while `factory.open_session` is running, any created handle is dropped immediately.
    pub async fn handle_open_request_with_liveness(
        &self,
        peer_id: DeviceId,
        peer_name: &str,
        req: OpenMediaSessionRequest,
        mut peer_shutdown_rx: Option<watch::Receiver<bool>>,
    ) -> OpenMediaSessionResponse {
        let current_policy = || {
            let store = self.trust_store.read().unwrap();
            match store.get(&peer_id) {
                Some(rec) if !rec.revoked => rec.acl.effective_incoming_remote_policy(),
                _ => IncomingRemotePolicy::Deny,
            }
        };

        let policy = current_policy();

        let display_mode = match MediaDisplayModeProto::try_from(req.display_mode)
            .unwrap_or(MediaDisplayModeProto::MediaDisplayModePhysical)
        {
            MediaDisplayModeProto::MediaDisplayModePhysical => MediaDisplayMode::Physical,
            MediaDisplayModeProto::MediaDisplayModeVirtual => MediaDisplayMode::Virtual {
                width: req.virtual_width.clamp(360, 4096),
                height: req.virtual_height.clamp(360, 4096),
                dpi: req.virtual_dpi.clamp(120, 640),
            },
        };

        match policy {
            IncomingRemotePolicy::Deny => {
                return OpenMediaSessionResponse {
                    request_id: req.request_id,
                    status: OpenMediaSessionStatus::DeniedByAcl as i32,
                    media_session_id: 0,
                    host_udp_port: 0,
                    assigned_display_id: 0,
                    message: "incoming remote control is disabled in Per-Peer ACL".into(),
                    audio_degraded: false,
                };
            }
            IncomingRemotePolicy::Ask => {
                let (tx, rx) = oneshot::channel();
                let now = Instant::now();
                let expires_at = now + self.approval_timeout;
                let notif = if req.notification_key.is_empty() {
                    None
                } else {
                    Some(req.notification_key.clone())
                };
                // Mint a server-side approval ID so remote peers cannot collide or spoof slots.
                let approval_id = self.next_approval_id.fetch_add(1, Ordering::AcqRel);
                {
                    let mut guard = self.pending_approvals.lock().unwrap();
                    guard.retain(|_, slot| now < slot.expires_at);
                    let peer_pending = guard.values().filter(|s| s.peer_id == peer_id).count();
                    if peer_pending >= MAX_PENDING_APPROVALS_PER_PEER
                        || guard.len() >= MAX_PENDING_APPROVALS_GLOBAL
                    {
                        return OpenMediaSessionResponse {
                            request_id: req.request_id,
                            status: OpenMediaSessionStatus::DeniedByUser as i32,
                            media_session_id: 0,
                            host_udp_port: 0,
                            assigned_display_id: 0,
                            message: "too many pending remote control approval requests".into(),
                            audio_degraded: false,
                        };
                    }
                    guard.insert(
                        approval_id,
                        PendingApprovalSlot {
                            peer_id,
                            snapshot: PendingMediaApprovalSnapshot {
                                request_id: approval_id,
                                peer_id: peer_id.to_string(),
                                peer_name: peer_name.to_owned(),
                                display_mode: display_mode.clone(),
                                notification_key: notif,
                                remaining_secs: self.approval_timeout.as_secs(),
                            },
                            expires_at,
                            decision_tx: Some(tx),
                        },
                    );
                }

                let wait_fut = async {
                    if let Some(ref mut shutdown_rx) = peer_shutdown_rx {
                        if *shutdown_rx.borrow() {
                            return false;
                        }
                        tokio::select! {
                            res = tokio::time::timeout(self.approval_timeout, rx) => {
                                matches!(res, Ok(Ok(true)))
                            }
                            _ = shutdown_rx.changed() => false,
                        }
                    } else {
                        matches!(
                            tokio::time::timeout(self.approval_timeout, rx).await,
                            Ok(Ok(true))
                        )
                    }
                };
                let approved = wait_fut.await;
                self.pending_approvals.lock().unwrap().remove(&approval_id);
                if !approved {
                    return OpenMediaSessionResponse {
                        request_id: req.request_id,
                        status: OpenMediaSessionStatus::DeniedByUser as i32,
                        media_session_id: 0,
                        host_udp_port: 0,
                        assigned_display_id: 0,
                        message: "remote control request denied or timed out".into(),
                        audio_degraded: false,
                    };
                }
                // Re-verify peer is still trusted and not set to Deny after waiting for approval
                if current_policy() == IncomingRemotePolicy::Deny
                    || peer_shutdown_rx.as_ref().is_some_and(|r| *r.borrow())
                {
                    return OpenMediaSessionResponse {
                        request_id: req.request_id,
                        status: OpenMediaSessionStatus::DeniedByAcl as i32,
                        media_session_id: 0,
                        host_udp_port: 0,
                        assigned_display_id: 0,
                        message: "peer disconnected or policy changed before session launch".into(),
                        audio_degraded: false,
                    };
                }
            }
            IncomingRemotePolicy::Unattended => {}
        }

        // Risk #2 policy: when launching a notification deep-link into an independent virtual
        // display on a credential-locked phone, guide the user to unlock via physical mirror first.
        if matches!(display_mode, MediaDisplayMode::Virtual { .. })
            && !req.notification_key.is_empty()
            && self.factory.is_screen_locked()
        {
            return OpenMediaSessionResponse {
                request_id: req.request_id,
                status: OpenMediaSessionStatus::LockedNeedsPhysicalUnlock as i32,
                media_session_id: 0,
                host_udp_port: 0,
                assigned_display_id: 0,
                message: "device is credential-locked; unlock via physical screen mirror first to auto-open notification".into(),
                audio_degraded: false,
            };
        }

        // Enforce per-peer and global active media session caps BEFORE invoking `open_session`
        // so an Unattended peer cannot exhaust GPU/VRAM/virtual displays with rapid requests.
        {
            let sessions = self.active_sessions.read().unwrap();
            let peer_active = sessions.values().filter(|s| s.peer_id == peer_id).count();
            if peer_active >= MAX_ACTIVE_MEDIA_SESSIONS_PER_PEER
                || sessions.len() >= MAX_ACTIVE_MEDIA_SESSIONS_GLOBAL
            {
                return OpenMediaSessionResponse {
                    request_id: req.request_id,
                    status: OpenMediaSessionStatus::HostUnavailable as i32,
                    media_session_id: 0,
                    host_udp_port: 0,
                    assigned_display_id: 0,
                    message: "active media session limit reached".into(),
                    audio_degraded: false,
                };
            }
        }

        let media_session_id = self.next_session_id.fetch_add(1, Ordering::AcqRel);
        let spec = MediaSessionLaunchSpec {
            media_session_id,
            requester_id: peer_id,
            display_mode,
            notification_key: if req.notification_key.is_empty() {
                None
            } else {
                Some(req.notification_key)
            },
            target_package: if req.target_package.is_empty() {
                None
            } else {
                Some(req.target_package)
            },
            request_audio: req.request_audio,
        };

        match self.factory.open_session(spec).await {
            Ok(handle) => {
                let mut sessions = self.active_sessions.write().unwrap();
                let latest = current_policy();
                // Guard against disconnect or revocation racing with async `open_session`:
                // drop handle immediately rather than leaking GPU/capture resources!
                if latest == IncomingRemotePolicy::Deny
                    || (policy == IncomingRemotePolicy::Unattended
                        && latest == IncomingRemotePolicy::Ask)
                    || peer_shutdown_rx.as_ref().is_some_and(|r| *r.borrow())
                {
                    drop(sessions);
                    drop(handle);
                    return OpenMediaSessionResponse {
                        request_id: req.request_id,
                        status: OpenMediaSessionStatus::DeniedByAcl as i32,
                        media_session_id: 0,
                        host_udp_port: 0,
                        assigned_display_id: 0,
                        message: "peer disconnected or revoked during session startup".into(),
                        audio_degraded: false,
                    };
                }
                let peer_active = sessions.values().filter(|s| s.peer_id == peer_id).count();
                if peer_active >= MAX_ACTIVE_MEDIA_SESSIONS_PER_PEER
                    || sessions.len() >= MAX_ACTIVE_MEDIA_SESSIONS_GLOBAL
                {
                    drop(sessions);
                    drop(handle);
                    return OpenMediaSessionResponse {
                        request_id: req.request_id,
                        status: OpenMediaSessionStatus::HostUnavailable as i32,
                        media_session_id: 0,
                        host_udp_port: 0,
                        assigned_display_id: 0,
                        message: "active media session limit reached".into(),
                        audio_degraded: false,
                    };
                }
                let udp_port = handle.host_udp_port();
                let display_id = handle.assigned_display_id();
                let audio_degraded = handle.audio_degraded();
                self.constructed_count.fetch_add(1, Ordering::AcqRel);
                sessions.insert(
                    media_session_id,
                    ActiveSessionEntry {
                        peer_id,
                        _handle: handle,
                    },
                );
                OpenMediaSessionResponse {
                    request_id: req.request_id,
                    status: OpenMediaSessionStatus::Approved as i32,
                    media_session_id,
                    host_udp_port: u32::from(udp_port),
                    assigned_display_id: display_id,
                    message: String::new(),
                    audio_degraded,
                }
            }
            Err(err) => OpenMediaSessionResponse {
                request_id: req.request_id,
                status: OpenMediaSessionStatus::HostUnavailable as i32,
                media_session_id: 0,
                host_udp_port: 0,
                assigned_display_id: 0,
                message: err.to_string(),
                audio_degraded: false,
            },
        }
    }

    /// Close a specific media session and drop its underlying pipeline handle immediately.
    pub fn close_session(&self, media_session_id: u64) -> bool {
        self.active_sessions
            .write()
            .unwrap()
            .remove(&media_session_id)
            .is_some()
    }

    /// Close a specific media session ONLY if owned by `peer_id` (prevents cross-peer hijacking).
    pub fn close_session_for_peer(&self, peer_id: DeviceId, media_session_id: u64) -> bool {
        let mut guard = self.active_sessions.write().unwrap();
        if guard
            .get(&media_session_id)
            .is_some_and(|entry| entry.peer_id == peer_id)
        {
            guard.remove(&media_session_id);
            true
        } else {
            false
        }
    }

    /// Tear down all active media sessions AND cancel all pending approvals belonging to `peer_id`.
    pub fn close_sessions_for_peer(&self, peer_id: DeviceId) -> usize {
        {
            let mut pending = self.pending_approvals.lock().unwrap();
            let mut canceled = Vec::new();
            pending.retain(|_, slot| {
                if slot.peer_id == peer_id {
                    if let Some(tx) = slot.decision_tx.take() {
                        canceled.push(tx);
                    }
                    false
                } else {
                    true
                }
            });
            drop(pending);
            for tx in canceled {
                let _ = tx.send(false);
            }
        }
        let mut guard = self.active_sessions.write().unwrap();
        let before = guard.len();
        guard.retain(|_, entry| entry.peer_id != peer_id);
        before.saturating_sub(guard.len())
    }
}
