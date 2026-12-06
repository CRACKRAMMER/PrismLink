//! `systemd-logind` D-Bus integration for Linux SDDM remote control & opt-in lock-screen unlock.
//!
//! - **Scheme B (`SystemdLogindUnlocker`)**: Implements `prismlink_host_core::SessionUnlocker`
//!   using System D-Bus `org.freedesktop.login1.Manager.UnlockSession` for the active graphical
//!   session belonging to the current UID (gated by opt-in `auto_unlock_on_connect` + Polkit rule
//!   `/usr/share/polkit-1/rules.d/50-prismlink-unlock.rules`).
//! - **Scheme A (`SeatGraphicsState` / `decide_greeter_action` / `query_seat0_graphics_state`)**:
//!   Coordinates clean port handover between `prismlink-greeter.service` (`--system-greeter`)
//!   and the user's graphical `prismlink-host` daemon on login/logout.

use std::path::Path;
use std::process::Command;

use prismlink_host_core::{HostError, PlatformHealthItem, SessionUnlocker};
use tracing::{debug, info, warn};
use zbus::zvariant::OwnedObjectPath;

const POLKIT_RULE_SYSTEM_PATH: &str = "/usr/share/polkit-1/rules.d/50-prismlink-unlock.rules";
const POLKIT_RULE_ETC_PATH: &str = "/etc/polkit-1/rules.d/50-prismlink-unlock.rules";

/// Health check reporting whether the minimal-privilege Polkit auto-unlock rule is installed.
pub fn check_polkit_unlock_rule_health() -> PlatformHealthItem {
    let sys_ok = Path::new(POLKIT_RULE_SYSTEM_PATH).exists();
    let etc_ok = Path::new(POLKIT_RULE_ETC_PATH).exists();
    let ok = sys_ok || etc_ok;
    let detail = if sys_ok {
        format!("{POLKIT_RULE_SYSTEM_PATH} installed (opt-in auto-unlock ready)")
    } else if etc_ok {
        format!("{POLKIT_RULE_ETC_PATH} installed (opt-in auto-unlock ready)")
    } else {
        "50-prismlink-unlock.rules not installed (run setup-sddm-unattended.sh to enable opt-in auto-unlock)".into()
    };
    PlatformHealthItem {
        component: "polkit-auto-unlock".into(),
        ok,
        detail,
    }
}

/// Classification of the active graphical session on `seat0`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeatGraphicsState {
    /// Display manager greeter (SDDM / GDM / LightDM) is active on `seat0`.
    Greeter { session_id: String },
    /// A logged-in graphical user session (Wayland or X11) is active on `seat0`.
    UserSession {
        session_id: String,
        user: String,
        locked: bool,
    },
    /// No active graphical session (e.g. text TTY or transitional boot moment).
    None,
}

/// Action taken by the `--system-greeter` supervisor loop in response to `SeatGraphicsState`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GreeterHandoverAction {
    /// Start serving DRM/KMS + `/dev/uinput` on TCP/UDP while SDDM greeter is active.
    StartServing,
    /// User logged into a desktop session: shut down greeter server immediately to free TCP/UDP ports.
    StopAndHandover,
    /// Keep current serving/standby state unchanged.
    KeepCurrent,
}

/// Pure deterministic state transition function for `--system-greeter` handover (unit-tested).
pub fn decide_greeter_action(
    currently_serving: bool,
    seat_state: &SeatGraphicsState,
) -> GreeterHandoverAction {
    match seat_state {
        SeatGraphicsState::Greeter { .. } => {
            if currently_serving {
                GreeterHandoverAction::KeepCurrent
            } else {
                GreeterHandoverAction::StartServing
            }
        }
        SeatGraphicsState::UserSession { .. } => {
            if currently_serving {
                GreeterHandoverAction::StopAndHandover
            } else {
                GreeterHandoverAction::KeepCurrent
            }
        }
        SeatGraphicsState::None => {
            // Avoid flapping during transient display-manager switches; stay in current state
            // unless we were not serving yet.
            GreeterHandoverAction::KeepCurrent
        }
    }
}

/// Classify raw `logind` session properties into `SeatGraphicsState`.
pub(crate) fn classify_logind_session(
    session_id: &str,
    user: &str,
    class: &str,
    session_type: &str,
    locked: bool,
) -> SeatGraphicsState {
    let class_lc = class.trim().to_ascii_lowercase();
    let type_lc = session_type.trim().to_ascii_lowercase();
    let user_lc = user.trim().to_ascii_lowercase();
    let is_graphical = matches!(type_lc.as_str(), "wayland" | "x11");
    if !is_graphical {
        return SeatGraphicsState::None;
    }
    if class_lc == "greeter"
        || user_lc == "sddm"
        || user_lc == "plasmalogin"
        || user_lc == "gdm"
        || user_lc == "lightdm"
    {
        SeatGraphicsState::Greeter {
            session_id: session_id.to_owned(),
        }
    } else if class_lc == "user" || class_lc.is_empty() {
        SeatGraphicsState::UserSession {
            session_id: session_id.to_owned(),
            user: user.to_owned(),
            locked,
        }
    } else {
        SeatGraphicsState::None
    }
}

async fn read_dbus_prop<T>(
    conn: &zbus::Connection,
    path: &OwnedObjectPath,
    iface: &str,
    prop: &str,
) -> Option<T>
where
    T: TryFrom<zbus::zvariant::OwnedValue>,
{
    let reply = conn
        .call_method(
            Some("org.freedesktop.login1"),
            path.as_str(),
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(iface, prop),
        )
        .await
        .ok()?;
    let val: zbus::zvariant::OwnedValue = reply.body().deserialize().ok()?;
    T::try_from(val).ok()
}

/// Query System D-Bus `org.freedesktop.login1` for the active graphical state of `seat0`.
pub async fn query_seat0_graphics_state() -> Result<SeatGraphicsState, HostError> {
    let conn = zbus::Connection::system()
        .await
        .map_err(|e| HostError::Config(format!("failed to connect to System D-Bus: {e}")))?;

    // 1. Check seat0 ActiveSession directly first (fast path)
    let seat_path = OwnedObjectPath::try_from("/org/freedesktop/login1/seat/seat0")
        .map_err(|e| HostError::Config(format!("invalid seat0 object path: {e}")))?;
    if let Some((active_id, active_obj)) = read_dbus_prop::<(String, OwnedObjectPath)>(
        &conn,
        &seat_path,
        "org.freedesktop.login1.Seat",
        "ActiveSession",
    )
    .await
        && !active_id.is_empty()
    {
        let class = read_dbus_prop::<String>(
            &conn,
            &active_obj,
            "org.freedesktop.login1.Session",
            "Class",
        )
        .await
        .unwrap_or_default();
        let stype =
            read_dbus_prop::<String>(&conn, &active_obj, "org.freedesktop.login1.Session", "Type")
                .await
                .unwrap_or_default();
        let user =
            read_dbus_prop::<String>(&conn, &active_obj, "org.freedesktop.login1.Session", "Name")
                .await
                .unwrap_or_default();
        let locked = read_dbus_prop::<bool>(
            &conn,
            &active_obj,
            "org.freedesktop.login1.Session",
            "LockedHint",
        )
        .await
        .unwrap_or(false);
        let classified = classify_logind_session(&active_id, &user, &class, &stype, locked);
        if classified != SeatGraphicsState::None {
            return Ok(classified);
        }
    }

    // 2. Fallback: scan ListSessions on seat0 for an active greeter or graphical user session
    let reply = conn
        .call_method(
            Some("org.freedesktop.login1"),
            "/org/freedesktop/login1",
            Some("org.freedesktop.login1.Manager"),
            "ListSessions",
            &(),
        )
        .await
        .map_err(|e| HostError::Config(format!("logind ListSessions failed: {e}")))?;
    let sessions: Vec<(String, u32, String, String, OwnedObjectPath)> = reply
        .body()
        .deserialize()
        .map_err(|e| HostError::Config(format!("parse ListSessions: {e}")))?;

    let mut fallback_greeter = None;
    for (sid, _uid, user, seat, obj) in sessions {
        if seat != "seat0" {
            continue;
        }
        let active =
            read_dbus_prop::<bool>(&conn, &obj, "org.freedesktop.login1.Session", "Active")
                .await
                .unwrap_or(false);
        if !active {
            continue;
        }
        let class =
            read_dbus_prop::<String>(&conn, &obj, "org.freedesktop.login1.Session", "Class")
                .await
                .unwrap_or_default();
        let stype = read_dbus_prop::<String>(&conn, &obj, "org.freedesktop.login1.Session", "Type")
            .await
            .unwrap_or_default();
        let locked =
            read_dbus_prop::<bool>(&conn, &obj, "org.freedesktop.login1.Session", "LockedHint")
                .await
                .unwrap_or(false);
        match classify_logind_session(&sid, &user, &class, &stype, locked) {
            st @ SeatGraphicsState::UserSession { .. } => return Ok(st),
            st @ SeatGraphicsState::Greeter { .. } => fallback_greeter = Some(st),
            SeatGraphicsState::None => {}
        }
    }
    Ok(fallback_greeter.unwrap_or(SeatGraphicsState::None))
}

/// Scheme B: Linux `systemd-logind` lock-screen unlocker for the current user's active graphical session.
#[derive(Default)]
pub struct SystemdLogindUnlocker;

impl SystemdLogindUnlocker {
    pub fn new() -> Self {
        Self
    }

    async fn unlock_via_dbus() -> Result<bool, HostError> {
        let my_uid = unsafe { libc::geteuid() };
        let conn = zbus::Connection::system()
            .await
            .map_err(|e| HostError::Config(format!("System D-Bus connect failed: {e}")))?;

        let reply = conn
            .call_method(
                Some("org.freedesktop.login1"),
                "/org/freedesktop/login1",
                Some("org.freedesktop.login1.Manager"),
                "ListSessions",
                &(),
            )
            .await
            .map_err(|e| HostError::Config(format!("logind ListSessions failed: {e}")))?;

        let sessions: Vec<(String, u32, String, String, OwnedObjectPath)> = reply
            .body()
            .deserialize()
            .map_err(|e| HostError::Config(format!("parse ListSessions: {e}")))?;

        let env_sid = std::env::var("XDG_SESSION_ID").ok();
        let mut target_sid: Option<(String, bool)> = None;

        for (sid, uid, _user, _seat, obj) in sessions {
            if uid != my_uid {
                continue;
            }
            let stype =
                read_dbus_prop::<String>(&conn, &obj, "org.freedesktop.login1.Session", "Type")
                    .await
                    .unwrap_or_default();
            if !matches!(stype.as_str(), "wayland" | "x11") {
                continue;
            }
            let locked =
                read_dbus_prop::<bool>(&conn, &obj, "org.freedesktop.login1.Session", "LockedHint")
                    .await
                    .unwrap_or(false);
            let is_env_match = env_sid.as_deref() == Some(sid.as_str());
            if is_env_match || target_sid.is_none() || locked {
                target_sid = Some((sid, locked));
                if is_env_match {
                    break;
                }
            }
        }

        let Some((sid, locked)) = target_sid else {
            debug!(
                uid = my_uid,
                "No graphical logind session found for current UID"
            );
            return Ok(false);
        };
        if !locked {
            debug!(session_id = %sid, "Graphical session is not locked; skipping UnlockSession");
            return Ok(false);
        }

        match conn
            .call_method(
                Some("org.freedesktop.login1"),
                "/org/freedesktop/login1",
                Some("org.freedesktop.login1.Manager"),
                "UnlockSession",
                &(sid.as_str(),),
            )
            .await
        {
            Ok(_) => {
                info!(session_id = %sid, "Unlocked graphical session via org.freedesktop.login1.Manager.UnlockSession");
                Ok(true)
            }
            Err(dbus_err) => {
                warn!(
                    session_id = %sid,
                    error = %dbus_err,
                    "D-Bus UnlockSession failed; attempting direct /usr/bin/loginctl unlock-session fallback"
                );
                let status = Command::new("/usr/bin/loginctl")
                    .args(["unlock-session", &sid])
                    .status()
                    .map_err(|e| {
                        HostError::Config(format!(
                            "UnlockSession D-Bus failed ({dbus_err}) and loginctl spawn failed: {e}"
                        ))
                    })?;
                if status.success() {
                    info!(session_id = %sid, "Unlocked graphical session via loginctl unlock-session");
                    Ok(true)
                } else {
                    Err(HostError::Config(format!(
                        "UnlockSession rejected (ensure 50-prismlink-unlock.rules is installed): {dbus_err}"
                    )))
                }
            }
        }
    }
}

impl SessionUnlocker for SystemdLogindUnlocker {
    fn unlock_active_session(&self) -> Result<bool, HostError> {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(HostError::Io)?;
        rt.block_on(Self::unlock_via_dbus())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greeter_handover_state_machine_handles_login_and_logout_transitions() {
        let greeter = SeatGraphicsState::Greeter {
            session_id: "c1".into(),
        };
        let user = SeatGraphicsState::UserSession {
            session_id: "2".into(),
            user: "alice".into(),
            locked: false,
        };

        // 1. Boot directly into SDDM greeter -> start serving
        assert_eq!(
            decide_greeter_action(false, &greeter),
            GreeterHandoverAction::StartServing
        );
        // 2. Stay serving while still on SDDM greeter
        assert_eq!(
            decide_greeter_action(true, &greeter),
            GreeterHandoverAction::KeepCurrent
        );
        // 3. User logs in -> immediately stop & free ports for user daemon
        assert_eq!(
            decide_greeter_action(true, &user),
            GreeterHandoverAction::StopAndHandover
        );
        // 4. Stay standby while user session is running
        assert_eq!(
            decide_greeter_action(false, &user),
            GreeterHandoverAction::KeepCurrent
        );
        // 5. User logs out back to SDDM -> resume greeter daemon automatically
        assert_eq!(
            decide_greeter_action(false, &greeter),
            GreeterHandoverAction::StartServing
        );
        // 6. Transient None state -> do not flap
        assert_eq!(
            decide_greeter_action(true, &SeatGraphicsState::None),
            GreeterHandoverAction::KeepCurrent
        );
        assert_eq!(
            decide_greeter_action(false, &SeatGraphicsState::None),
            GreeterHandoverAction::KeepCurrent
        );
    }

    #[test]
    fn classify_logind_session_distinguishes_greeter_user_and_tty() {
        assert_eq!(
            classify_logind_session("c1", "sddm", "greeter", "wayland", false),
            SeatGraphicsState::Greeter {
                session_id: "c1".into()
            }
        );
        assert_eq!(
            classify_logind_session("c1", "plasmalogin", "greeter", "wayland", false),
            SeatGraphicsState::Greeter {
                session_id: "c1".into()
            }
        );
        assert_eq!(
            classify_logind_session("2", "alice", "user", "wayland", true),
            SeatGraphicsState::UserSession {
                session_id: "2".into(),
                user: "alice".into(),
                locked: true
            }
        );
        assert_eq!(
            classify_logind_session("3", "alice", "user", "tty", false),
            SeatGraphicsState::None
        );
    }
}
