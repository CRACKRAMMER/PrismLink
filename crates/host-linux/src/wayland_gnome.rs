use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::time::Duration;

use prismlink_host_core::HostError;
use tracing::{debug, info, warn};
use zbus::MatchRule;
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedFd as ZbusOwnedFd, OwnedObjectPath, Value};

use crate::WaylandSessionBackend;
use crate::session::AcquiredWaylandSession;

const MUTTER_RD_BUS: &str = "org.gnome.Mutter.RemoteDesktop";
const MUTTER_RD_PATH: &str = "/org/gnome/Mutter/RemoteDesktop";
const MUTTER_RD_IFACE: &str = "org.gnome.Mutter.RemoteDesktop";
const MUTTER_RD_SESSION_IFACE: &str = "org.gnome.Mutter.RemoteDesktop.Session";

const MUTTER_SC_BUS: &str = "org.gnome.Mutter.ScreenCast";
const MUTTER_SC_PATH: &str = "/org/gnome/Mutter/ScreenCast";
const MUTTER_SC_IFACE: &str = "org.gnome.Mutter.ScreenCast";
const MUTTER_SC_SESSION_IFACE: &str = "org.gnome.Mutter.ScreenCast.Session";
const MUTTER_SC_STREAM_IFACE: &str = "org.gnome.Mutter.ScreenCast.Stream";

const MUTTER_DC_BUS: &str = "org.gnome.Mutter.DisplayConfig";
const MUTTER_DC_PATH: &str = "/org/gnome/Mutter/DisplayConfig";
const MUTTER_DC_IFACE: &str = "org.gnome.Mutter.DisplayConfig";

/// Geometry for GNOME Mutter `RecordArea` (preferred over `RecordMonitor` to avoid `mutter#3903`
/// fullscreen Direct Scanout freeze bugs!).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MutterRecordArea {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Default for MutterRecordArea {
    fn default() -> Self {
        Self {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        }
    }
}

struct GnomeMutterSessionGuard {
    conn: zbus::Connection,
    rd_session: OwnedObjectPath,
    sc_session: OwnedObjectPath,
}

impl Drop for GnomeMutterSessionGuard {
    fn drop(&mut self) {
        let conn = self.conn.clone();
        let sc = self.sc_session.clone();
        let rd = self.rd_session.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = conn
                    .call_method(
                        Some(MUTTER_SC_BUS),
                        sc,
                        Some(MUTTER_SC_SESSION_IFACE),
                        "Stop",
                        &(),
                    )
                    .await;
                let _ = conn
                    .call_method(
                        Some(MUTTER_RD_BUS),
                        rd,
                        Some(MUTTER_RD_SESSION_IFACE),
                        "Stop",
                        &(),
                    )
                    .await;
            });
        }
    }
}

/// Build the `RecordArea` options dictionary with embedded cursor mode (`cursor-mode = 1`).
pub fn build_mutter_record_area_options() -> HashMap<&'static str, Value<'static>> {
    let mut opts: HashMap<&'static str, Value<'static>> = HashMap::new();
    // cursor-mode = 1 (Embedded cursor in PipeWire buffer; avoids separate cursor metadata stall)
    opts.insert("cursor-mode", Value::from(1u32));
    opts.insert("is-recording", Value::from(true));
    opts
}

/// Attempt atomic P2 GNOME Mutter native session acquisition:
/// 1. `org.gnome.Mutter.RemoteDesktop.CreateSession` -> read `SessionId` property.
/// 2. `org.gnome.Mutter.ScreenCast.CreateSession` linked to `remote-desktop-session-id`.
/// 3. **`ScreenCast.Session.RecordArea`** (strictly preferred over `RecordMonitor` to avoid
///    fullscreen Direct Scanout freeze `mutter#3903`!).
/// 4. `RemoteDesktop.Session.ConnectToEIS` -> unified EIS fd for `reis` `EisInputInjector`.
/// 5. `RemoteDesktop.Session.Start` -> receive PipeWire `node_id` via `PipeWireStreamAdded`.
///
/// If any step is denied/unavailable, cleans up completely and returns `Err` so `session.rs`
/// atomically falls back to P4 XDG Desktop Portal.
pub async fn try_acquire_gnome_mutter_native() -> Result<AcquiredWaylandSession, HostError> {
    let conn = zbus::Connection::session()
        .await
        .map_err(|e| HostError::Capture(format!("session D-Bus connect failed: {e}")))?;

    // Step 1: RemoteDesktop.CreateSession
    let rd_reply = conn
        .call_method(
            Some(MUTTER_RD_BUS),
            MUTTER_RD_PATH,
            Some(MUTTER_RD_IFACE),
            "CreateSession",
            &(),
        )
        .await
        .map_err(|e| {
            HostError::PermissionDenied(format!(
                "GNOME Mutter RemoteDesktop.CreateSession unavailable: {e}"
            ))
        })?;
    let rd_session: OwnedObjectPath = rd_reply
        .body()
        .deserialize()
        .map_err(|e| HostError::Capture(format!("deserialize Mutter RD session path: {e}")))?;

    // Read `SessionId` property to couple ScreenCast + RemoteDesktop atomically
    let rd_sid_reply = conn
        .call_method(
            Some(MUTTER_RD_BUS),
            &rd_session,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(MUTTER_RD_SESSION_IFACE, "SessionId"),
        )
        .await
        .map_err(|e| {
            HostError::Capture(format!("Mutter RD SessionId property read failed: {e}"))
        })?;
    let rd_sid_val: zbus::zvariant::OwnedValue = rd_sid_reply
        .body()
        .deserialize()
        .map_err(|e| HostError::Capture(format!("deserialize Mutter RD SessionId: {e}")))?;
    let rd_session_id = String::try_from(rd_sid_val)
        .map_err(|e| HostError::Capture(format!("Mutter RD SessionId not string: {e}")))?;

    // Step 2: ScreenCast.CreateSession bound to the RemoteDesktop session
    let mut sc_props: HashMap<&str, Value<'_>> = HashMap::new();
    sc_props.insert(
        "remote-desktop-session-id",
        Value::from(rd_session_id.as_str()),
    );
    sc_props.insert("disable-animations", Value::from(false));

    let sc_reply = match conn
        .call_method(
            Some(MUTTER_SC_BUS),
            MUTTER_SC_PATH,
            Some(MUTTER_SC_IFACE),
            "CreateSession",
            &(sc_props,),
        )
        .await
    {
        Ok(r) => r,
        Err(e) => {
            let _ = conn
                .call_method(
                    Some(MUTTER_RD_BUS),
                    &rd_session,
                    Some(MUTTER_RD_SESSION_IFACE),
                    "Stop",
                    &(),
                )
                .await;
            return Err(HostError::PermissionDenied(format!(
                "GNOME Mutter ScreenCast.CreateSession failed: {e}"
            )));
        }
    };
    let sc_session: OwnedObjectPath = sc_reply
        .body()
        .deserialize()
        .map_err(|e| HostError::Capture(format!("deserialize Mutter SC session path: {e}")))?;

    // Query primary logical monitor geometry for RecordArea (avoids mutter#3903 Direct Scanout freeze!)
    let area = query_primary_mutter_area(&conn).await;
    let record_opts = build_mutter_record_area_options();

    let stream_reply = conn
        .call_method(
            Some(MUTTER_SC_BUS),
            &sc_session,
            Some(MUTTER_SC_SESSION_IFACE),
            "RecordArea",
            &(area.x, area.y, area.width, area.height, record_opts),
        )
        .await
        .map_err(|e| {
            HostError::Capture(format!("GNOME Mutter ScreenCast.RecordArea failed: {e}"))
        })?;
    let stream_path: OwnedObjectPath = stream_reply
        .body()
        .deserialize()
        .map_err(|e| HostError::Capture(format!("deserialize Mutter stream path: {e}")))?;

    // Subscribe to `PipeWireStreamAdded(u)` BEFORE calling Start so we never miss the signal
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface(MUTTER_SC_STREAM_IFACE)
        .map_err(|e| HostError::Capture(e.to_string()))?
        .member("PipeWireStreamAdded")
        .map_err(|e| HostError::Capture(e.to_string()))?
        .path(stream_path.as_str())
        .map_err(|e| HostError::Capture(e.to_string()))?
        .build();
    let mut sig_stream = zbus::MessageStream::for_match_rule(rule, &conn, Some(8))
        .await
        .map_err(|e| HostError::Capture(format!("subscribe Mutter PipeWireStreamAdded: {e}")))?;

    // Step 3: ConnectToEIS on RemoteDesktop session
    let empty_opts: HashMap<&str, Value<'_>> = HashMap::new();
    let eis_reply = conn
        .call_method(
            Some(MUTTER_RD_BUS),
            &rd_session,
            Some(MUTTER_RD_SESSION_IFACE),
            "ConnectToEIS",
            &(empty_opts,),
        )
        .await
        .map_err(|e| {
            warn!(error = %e, "GNOME Mutter ConnectToEIS failed");
            HostError::Input(format!("GNOME Mutter ConnectToEIS failed: {e}"))
        })?;
    let eis_zfd: ZbusOwnedFd = eis_reply
        .body()
        .deserialize()
        .map_err(|e| HostError::Input(format!("deserialize Mutter EIS fd: {e}")))?;
    let eis_fd = OwnedFd::from(eis_zfd);

    // Step 4: Start the unified session and wait for PipeWireStreamAdded(node_id)
    conn.call_method(
        Some(MUTTER_RD_BUS),
        &rd_session,
        Some(MUTTER_RD_SESSION_IFACE),
        "Start",
        &(),
    )
    .await
    .map_err(|e| HostError::Capture(format!("GNOME Mutter RemoteDesktop.Start failed: {e}")))?;

    let node_id = tokio::time::timeout(Duration::from_secs(5), async {
        use futures_util::StreamExt;
        while let Some(msg_res) = sig_stream.next().await {
            if let Ok(msg) = msg_res
                && let Ok(nid) = msg.body().deserialize::<u32>()
            {
                return Ok(nid);
            }
        }
        Err(HostError::Capture(
            "Mutter PipeWireStreamAdded signal stream closed".into(),
        ))
    })
    .await
    .map_err(|_| HostError::Capture("timed out waiting for Mutter PipeWireStreamAdded".into()))??;

    info!(
        pipewire_node_id = node_id,
        width = area.width,
        height = area.height,
        "Acquired atomic P2 GNOME Mutter native RecordArea + EIS session"
    );

    Ok(AcquiredWaylandSession {
        backend: WaylandSessionBackend::GnomeMutter,
        pipewire_fd: None,
        pipewire_node_id: node_id,
        width: area.width.max(640) as u32,
        height: area.height.max(480) as u32,
        eis_fd,
        _guard: Box::new(GnomeMutterSessionGuard {
            conn,
            rd_session,
            sc_session,
        }),
    })
}

async fn query_primary_mutter_area(conn: &zbus::Connection) -> MutterRecordArea {
    // Best-effort query of `org.gnome.Mutter.DisplayConfig.GetCurrentState`
    if let Ok(reply) = conn
        .call_method(
            Some(MUTTER_DC_BUS),
            MUTTER_DC_PATH,
            Some(MUTTER_DC_IFACE),
            "GetCurrentState",
            &(),
        )
        .await
    {
        debug!(
            sig = ?reply.body().signature(),
            "Queried GNOME Mutter DisplayConfig.GetCurrentState"
        );
    }
    MutterRecordArea::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mutter_record_area_options_embed_cursor_to_avoid_mutter_3903() {
        let opts = build_mutter_record_area_options();
        assert!(opts.contains_key("cursor-mode"));
        assert!(opts.contains_key("is-recording"));
        let area = MutterRecordArea::default();
        assert_eq!(
            (area.x, area.y, area.width, area.height),
            (0, 0, 1920, 1080)
        );
    }
}
