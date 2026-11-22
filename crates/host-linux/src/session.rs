use std::os::fd::OwnedFd;

use prismlink_host_core::{HostError, WaylandBackendMode};
use tracing::{info, warn};

use crate::WaylandSessionBackend;
use crate::portal::acquire_portal_session;
use crate::wayland_gnome::try_acquire_gnome_mutter_native;
use crate::wayland_kde::try_acquire_kde_native;

/// Unified Wayland capture + EIS input session handed identically by P1 KDE Native,
/// P2 GNOME Mutter (`RecordArea` + EIS), or P4 Portal to the downstream PipeWire & `reis` pipelines.
pub struct AcquiredWaylandSession {
    pub backend: WaylandSessionBackend,
    pub pipewire_fd: Option<OwnedFd>,
    pub pipewire_node_id: u32,
    pub width: u32,
    pub height: u32,
    pub eis_fd: OwnedFd,
    pub(crate) _guard: Box<dyn Send>,
}

/// Acquire a unified Wayland screencast + EIS session honoring `--wayland-backend=auto|kde|gnome|portal`.
///
/// Four-tier routing locked by AGENTS.md:
/// - P1 KDE Plasma 6 (`zkde_screencast_unstable_v1` + `org.kde.KWin.EIS.RemoteDesktop`)
/// - P2 GNOME Mutter (`org.gnome.Mutter.ScreenCast` RecordArea + `RemoteDesktop` EIS)
/// - P4 XDG Desktop Portal (`persist_mode = 2` + atomic `restore_token` rotation)
pub async fn acquire_wayland_session(
    mode: WaylandBackendMode,
    detected: WaylandSessionBackend,
) -> Result<AcquiredWaylandSession, HostError> {
    match mode {
        WaylandBackendMode::Kde => try_acquire_kde_native().await,
        WaylandBackendMode::Gnome => try_acquire_gnome_mutter_native().await,
        WaylandBackendMode::Portal => acquire_portal_session().await,
        WaylandBackendMode::Auto => match detected {
            WaylandSessionBackend::KdePlasma6 => match try_acquire_kde_native().await {
                Ok(session) => Ok(session),
                Err(e) => {
                    warn!(
                        error = %e,
                        "P1 KDE native session unavailable; atomically falling back to P4 XDG Desktop Portal (see docs/linux-kde-setup.md for prompt-free .desktop installation)"
                    );
                    acquire_portal_session().await
                }
            },
            WaylandSessionBackend::GnomeMutter => match try_acquire_gnome_mutter_native().await {
                Ok(session) => Ok(session),
                Err(e) => {
                    warn!(
                        error = %e,
                        "P2 GNOME Mutter native session unavailable; atomically falling back to P4 XDG Desktop Portal"
                    );
                    acquire_portal_session().await
                }
            },
            _ => {
                info!(?detected, "acquiring XDG Desktop Portal session");
                acquire_portal_session().await
            }
        },
    }
}
