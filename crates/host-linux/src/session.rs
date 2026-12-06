use std::os::fd::OwnedFd;
use std::sync::Arc;

use prismlink_host_core::{HostError, WaylandBackendMode};
use prismlink_media_common::DisplayInfo;
use tracing::{info, warn};
use zbus::zvariant::OwnedObjectPath;

use crate::WaylandSessionBackend;
use crate::portal::acquire_portal_session;
use crate::wayland_gnome::try_acquire_gnome_mutter_native;
use crate::wayland_kde::try_acquire_kde_native;
use crate::wayland_wlroots::try_acquire_wlroots_native;

/// Callback opening an additional PipeWire capture node for a secondary `display_id`
/// (supports live display switching & concurrent multi-monitor `stream_id = 1..=3` windows).
pub type DisplayNodeOpener =
    Arc<dyn Fn(u32) -> Result<(Option<OwnedFd>, u32, Box<dyn Send>), HostError> + Send + Sync>;

/// Unified Wayland capture + EIS input session handed identically by P1 KDE Native,
/// P2 GNOME Mutter (`RecordArea` + EIS), or P4 Portal to the downstream PipeWire & `reis` pipelines.
pub struct AcquiredWaylandSession {
    pub backend: WaylandSessionBackend,
    pub pipewire_fd: Option<OwnedFd>,
    pub pipewire_node_id: u32,
    pub width: u32,
    pub height: u32,
    pub displays: Vec<DisplayInfo>,
    pub display_node_opener: Option<DisplayNodeOpener>,
    pub eis_fd: OwnedFd,
    pub clipboard_session_path: Option<OwnedObjectPath>,
    pub(crate) _guard: Box<dyn Send>,
}

/// Acquire a unified Wayland screencast + EIS session honoring `--wayland-backend=auto|kde|gnome|portal`.
///
/// Four-tier routing priority:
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
        WaylandBackendMode::Wlroots => match try_acquire_wlroots_native().await {
            Ok(session) => Ok(session),
            Err(e) => {
                warn!(
                    error = %e,
                    "P3 wlroots session unavailable; falling back to P4 XDG Desktop Portal"
                );
                acquire_portal_session().await
            }
        },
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
            WaylandSessionBackend::Wlroots => match try_acquire_wlroots_native().await {
                Ok(session) => Ok(session),
                Err(e) => {
                    warn!(
                        error = %e,
                        "P3 wlroots native session unavailable; atomically falling back to P4 XDG Desktop Portal"
                    );
                    acquire_portal_session().await
                }
            },
            WaylandSessionBackend::XdgPortalFallback => {
                info!(?detected, "acquiring XDG Desktop Portal session");
                acquire_portal_session().await
            }
        },
    }
}
