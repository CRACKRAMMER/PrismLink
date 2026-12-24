use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::time::Duration;

use prismlink_host_core::HostError;
use prismlink_media_common::DisplayInfo;
use tracing::{debug, info, warn};
use zbus::MatchRule;
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedFd as ZbusOwnedFd, OwnedObjectPath, OwnedValue, Value};

use crate::WaylandSessionBackend;
use crate::session::{AcquiredWaylandSession, DisplayNodeOpener};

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
    rt_handle: tokio::runtime::Handle,
}

impl Drop for GnomeMutterSessionGuard {
    fn drop(&mut self) {
        let conn = self.conn.clone();
        let sc = self.sc_session.clone();
        let rd = self.rd_session.clone();
        self.rt_handle.spawn(async move {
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
    let stop_mutter_sessions = async |rd: &OwnedObjectPath, sc: Option<&OwnedObjectPath>| {
        if let Some(sc_path) = sc {
            let _ = conn
                .call_method(
                    Some(MUTTER_SC_BUS),
                    sc_path,
                    Some(MUTTER_SC_SESSION_IFACE),
                    "Stop",
                    &(),
                )
                .await;
        }
        let _ = conn
            .call_method(
                Some(MUTTER_RD_BUS),
                rd,
                Some(MUTTER_RD_SESSION_IFACE),
                "Stop",
                &(),
            )
            .await;
    };

    let rd_sid_reply = match conn
        .call_method(
            Some(MUTTER_RD_BUS),
            &rd_session,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(MUTTER_RD_SESSION_IFACE, "SessionId"),
        )
        .await
    {
        Ok(r) => r,
        Err(e) => {
            stop_mutter_sessions(&rd_session, None).await;
            return Err(HostError::Capture(format!(
                "Mutter RD SessionId property read failed: {e}"
            )));
        }
    };
    let rd_sid_val: zbus::zvariant::OwnedValue = match rd_sid_reply.body().deserialize() {
        Ok(v) => v,
        Err(e) => {
            stop_mutter_sessions(&rd_session, None).await;
            return Err(HostError::Capture(format!(
                "deserialize Mutter RD SessionId: {e}"
            )));
        }
    };
    let rd_session_id = match String::try_from(rd_sid_val) {
        Ok(s) => s,
        Err(e) => {
            stop_mutter_sessions(&rd_session, None).await;
            return Err(HostError::Capture(format!(
                "Mutter RD SessionId not string: {e}"
            )));
        }
    };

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
            stop_mutter_sessions(&rd_session, None).await;
            return Err(HostError::PermissionDenied(format!(
                "GNOME Mutter ScreenCast.CreateSession failed: {e}"
            )));
        }
    };
    let sc_session: OwnedObjectPath = match sc_reply.body().deserialize() {
        Ok(p) => p,
        Err(e) => {
            stop_mutter_sessions(&rd_session, None).await;
            return Err(HostError::Capture(format!(
                "deserialize Mutter SC session path: {e}"
            )));
        }
    };

    // Query all logical monitor geometries via `org.gnome.Mutter.DisplayConfig.GetCurrentState`
    // (avoids mutter#3903 Direct Scanout freeze AND populates real multi-monitor DisplayInfo!)
    let mutter_monitors = query_mutter_monitors(&conn).await;
    let (displays, areas): (Vec<DisplayInfo>, Vec<MutterRecordArea>) =
        mutter_monitors.into_iter().unzip();
    let area = areas.first().copied().unwrap_or_default();
    let record_opts = build_mutter_record_area_options();

    let stream_reply = match conn
        .call_method(
            Some(MUTTER_SC_BUS),
            &sc_session,
            Some(MUTTER_SC_SESSION_IFACE),
            "RecordArea",
            &(area.x, area.y, area.width, area.height, record_opts),
        )
        .await
    {
        Ok(r) => r,
        Err(e) => {
            stop_mutter_sessions(&rd_session, Some(&sc_session)).await;
            return Err(HostError::Capture(format!(
                "GNOME Mutter ScreenCast.RecordArea failed: {e}"
            )));
        }
    };
    let stream_path: OwnedObjectPath = match stream_reply.body().deserialize() {
        Ok(p) => p,
        Err(e) => {
            stop_mutter_sessions(&rd_session, Some(&sc_session)).await;
            return Err(HostError::Capture(format!(
                "deserialize Mutter stream path: {e}"
            )));
        }
    };

    // Subscribe to `PipeWireStreamAdded(u)` BEFORE calling Start so we never miss the signal
    let rule = match MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface(MUTTER_SC_STREAM_IFACE)
        .and_then(|b| b.member("PipeWireStreamAdded"))
        .and_then(|b| b.path(stream_path.as_str()))
    {
        Ok(b) => b.build(),
        Err(e) => {
            stop_mutter_sessions(&rd_session, Some(&sc_session)).await;
            return Err(HostError::Capture(e.to_string()));
        }
    };
    let mut sig_stream = match zbus::MessageStream::for_match_rule(rule, &conn, Some(8)).await {
        Ok(s) => s,
        Err(e) => {
            stop_mutter_sessions(&rd_session, Some(&sc_session)).await;
            return Err(HostError::Capture(format!(
                "subscribe Mutter PipeWireStreamAdded: {e}"
            )));
        }
    };

    // Step 3: ConnectToEIS on RemoteDesktop session
    let empty_opts: HashMap<&str, Value<'_>> = HashMap::new();
    let eis_reply = match conn
        .call_method(
            Some(MUTTER_RD_BUS),
            &rd_session,
            Some(MUTTER_RD_SESSION_IFACE),
            "ConnectToEIS",
            &(empty_opts,),
        )
        .await
    {
        Ok(r) => r,
        Err(e) => {
            warn!(error = %e, "GNOME Mutter ConnectToEIS failed");
            stop_mutter_sessions(&rd_session, Some(&sc_session)).await;
            return Err(HostError::Input(format!(
                "GNOME Mutter ConnectToEIS failed: {e}"
            )));
        }
    };
    let eis_zfd: ZbusOwnedFd = match eis_reply.body().deserialize() {
        Ok(f) => f,
        Err(e) => {
            stop_mutter_sessions(&rd_session, Some(&sc_session)).await;
            return Err(HostError::Input(format!("deserialize Mutter EIS fd: {e}")));
        }
    };
    let eis_fd = OwnedFd::from(eis_zfd);

    // Step 3b: Enable GNOME Mutter D-Bus clipboard BEFORE RemoteDesktop.Start() (Mutter protocol spec).
    let clip_opts: HashMap<&str, Value<'_>> = HashMap::new();
    let _ = conn
        .call_method(
            Some(MUTTER_RD_BUS),
            &rd_session,
            Some(MUTTER_RD_SESSION_IFACE),
            "EnableClipboard",
            &(clip_opts,),
        )
        .await;

    // Step 4: Start the unified session and wait for PipeWireStreamAdded(node_id)
    if let Err(e) = conn
        .call_method(
            Some(MUTTER_RD_BUS),
            &rd_session,
            Some(MUTTER_RD_SESSION_IFACE),
            "Start",
            &(),
        )
        .await
    {
        stop_mutter_sessions(&rd_session, Some(&sc_session)).await;
        return Err(HostError::Capture(format!(
            "GNOME Mutter RemoteDesktop.Start failed: {e}"
        )));
    }

    let node_id = match tokio::time::timeout(Duration::from_secs(5), async {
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
    {
        Ok(Ok(nid)) => nid,
        Ok(Err(e)) => {
            stop_mutter_sessions(&rd_session, Some(&sc_session)).await;
            return Err(e);
        }
        Err(_) => {
            stop_mutter_sessions(&rd_session, Some(&sc_session)).await;
            return Err(HostError::Capture(
                "timed out waiting for Mutter PipeWireStreamAdded".into(),
            ));
        }
    };

    let rt_handle_opener = tokio::runtime::Handle::current();
    let rt_handle_guard = rt_handle_opener.clone();
    let areas_arc = Arc::new(areas);
    let conn_opener = conn.clone();
    let display_node_opener: DisplayNodeOpener = Arc::new(move |display_id: u32| {
        let target_area = *areas_arc.get(display_id as usize).ok_or_else(|| {
            HostError::Capture(format!("GNOME Mutter display_id {display_id} out of range"))
        })?;
        let conn_c = conn_opener.clone();
        let rt_c = rt_handle_opener.clone();
        rt_handle_opener.block_on(open_mutter_record_area_stream(conn_c, target_area, rt_c))
    });

    info!(
        pipewire_node_id = node_id,
        width = area.width,
        height = area.height,
        display_count = displays.len(),
        "Acquired atomic P2 GNOME Mutter native RecordArea + EIS session"
    );

    Ok(AcquiredWaylandSession {
        backend: WaylandSessionBackend::GnomeMutter,
        pipewire_fd: None,
        pipewire_node_id: node_id,
        width: area.width.max(640) as u32,
        height: area.height.max(480) as u32,
        displays,
        display_node_opener: Some(display_node_opener),
        eis_fd,
        clipboard_session_path: Some(rd_session.clone()),
        _guard: Box::new(GnomeMutterSessionGuard {
            conn,
            rd_session,
            sc_session,
            rt_handle: rt_handle_guard,
        }),
    })
}

struct SingleMutterStreamGuard {
    conn: zbus::Connection,
    sc_session: OwnedObjectPath,
    rt_handle: tokio::runtime::Handle,
}

impl Drop for SingleMutterStreamGuard {
    fn drop(&mut self) {
        let conn = self.conn.clone();
        let sc = self.sc_session.clone();
        self.rt_handle.spawn(async move {
            let _ = conn
                .call_method(
                    Some(MUTTER_SC_BUS),
                    sc,
                    Some(MUTTER_SC_SESSION_IFACE),
                    "Stop",
                    &(),
                )
                .await;
        });
    }
}

async fn open_mutter_record_area_stream(
    conn: zbus::Connection,
    area: MutterRecordArea,
    rt_handle: tokio::runtime::Handle,
) -> Result<(Option<OwnedFd>, u32, Box<dyn Send>), HostError> {
    let sc_props: HashMap<&str, Value<'_>> = HashMap::new();
    let sc_reply = conn
        .call_method(
            Some(MUTTER_SC_BUS),
            MUTTER_SC_PATH,
            Some(MUTTER_SC_IFACE),
            "CreateSession",
            &(sc_props,),
        )
        .await
        .map_err(|e| HostError::Capture(format!("Mutter secondary CreateSession failed: {e}")))?;
    let sc_session: OwnedObjectPath = sc_reply
        .body()
        .deserialize()
        .map_err(|e| HostError::Capture(format!("deserialize Mutter secondary SC path: {e}")))?;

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
        .map_err(|e| HostError::Capture(format!("Mutter secondary RecordArea failed: {e}")))?;
    let stream_path: OwnedObjectPath = stream_reply
        .body()
        .deserialize()
        .map_err(|e| HostError::Capture(format!("deserialize Mutter secondary stream: {e}")))?;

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
        .map_err(|e| HostError::Capture(format!("subscribe secondary PipeWireStreamAdded: {e}")))?;

    conn.call_method(
        Some(MUTTER_SC_BUS),
        &sc_session,
        Some(MUTTER_SC_SESSION_IFACE),
        "Start",
        &(),
    )
    .await
    .map_err(|e| HostError::Capture(format!("Mutter secondary ScreenCast.Start failed: {e}")))?;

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
            "Mutter secondary PipeWireStreamAdded stream closed".into(),
        ))
    })
    .await
    .map_err(|_| HostError::Capture("timed out waiting for secondary Mutter node_id".into()))??;

    Ok((
        None,
        node_id,
        Box::new(SingleMutterStreamGuard {
            conn,
            sc_session,
            rt_handle,
        }),
    ))
}

/// Physical monitor descriptor parsed from `org.gnome.Mutter.DisplayConfig.GetCurrentState`.
pub type MutterPhysicalMonitor = (
    (String, String, String, String),
    Vec<(
        String,
        i32,
        i32,
        f64,
        f64,
        Vec<f64>,
        HashMap<String, OwnedValue>,
    )>,
    HashMap<String, OwnedValue>,
);

/// Logical monitor descriptor parsed from `org.gnome.Mutter.DisplayConfig.GetCurrentState`.
pub type MutterLogicalMonitor = (
    i32,
    i32,
    f64,
    u32,
    bool,
    Vec<(String, String, String, String)>,
    HashMap<String, OwnedValue>,
);

/// Parse GNOME Mutter `DisplayConfig.GetCurrentState` monitors + logical monitors into ordered
/// `(DisplayInfo, MutterRecordArea)` pairs with primary monitor guaranteed at `display_id = 0`.
pub fn parse_mutter_display_config_state(
    physical: &[MutterPhysicalMonitor],
    logical: &[MutterLogicalMonitor],
) -> Vec<(DisplayInfo, MutterRecordArea)> {
    let mut mode_by_connector: HashMap<&str, (u32, u32, u32, String)> = HashMap::new();
    for ((connector, _vendor, product, _serial), modes, props) in physical {
        let current_mode = modes
            .iter()
            .find(|m| {
                m.6.get("is-current")
                    .and_then(|v| bool::try_from(v.clone()).ok())
                    .unwrap_or(false)
            })
            .or_else(|| modes.first());
        if let Some(m) = current_mode {
            let display_name = props
                .get("display-name")
                .and_then(|v| String::try_from(v.clone()).ok())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    if product.is_empty() {
                        connector.clone()
                    } else {
                        format!("{connector} ({product})")
                    }
                });
            let refresh_mhz = if m.3 > 1.0 {
                (m.3 * 1000.0).round() as u32
            } else {
                60_000
            };
            mode_by_connector.insert(
                connector.as_str(),
                (
                    m.1.max(320) as u32,
                    m.2.max(240) as u32,
                    refresh_mhz,
                    display_name,
                ),
            );
        }
    }

    let mut parsed: Vec<(bool, DisplayInfo, MutterRecordArea)> = Vec::new();
    for (x, y, scale, transform, is_primary, assigned, _props) in logical {
        let Some((connector, _, _, _)) = assigned.first() else {
            continue;
        };
        let (phys_w, phys_h, refresh_mhz, name) = mode_by_connector
            .get(connector.as_str())
            .cloned()
            .unwrap_or_else(|| (1920, 1080, 60_000, connector.clone()));
        // Transform 1, 3, 5, 7 represent 90/270 degree rotations -> swap width/height.
        let (rot_w, rot_h) = if matches!(transform, 1 | 3 | 5 | 7) {
            (phys_h, phys_w)
        } else {
            (phys_w, phys_h)
        };
        let eff_scale = if scale.is_finite() && *scale > 0.25 {
            *scale
        } else {
            1.0
        };
        let log_w = ((f64::from(rot_w) / eff_scale).round() as i32).max(320);
        let log_h = ((f64::from(rot_h) / eff_scale).round() as i32).max(240);
        parsed.push((
            *is_primary,
            DisplayInfo {
                display_id: 0,
                name,
                width: rot_w,
                height: rot_h,
                refresh_mhz,
                primary: *is_primary,
                hdr_capable: false,
                virtual_display: false,
            },
            MutterRecordArea {
                x: *x,
                y: *y,
                width: log_w,
                height: log_h,
            },
        ));
    }

    // Place primary display first at index 0
    parsed.sort_by_key(|(is_primary, _, _)| !*is_primary);
    parsed
        .into_iter()
        .enumerate()
        .map(|(idx, (_, mut info, area))| {
            info.display_id = idx as u32;
            if idx == 0 && !info.primary {
                info.primary = true;
            }
            (info, area)
        })
        .collect()
}

async fn query_mutter_monitors(conn: &zbus::Connection) -> Vec<(DisplayInfo, MutterRecordArea)> {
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
        if let Ok((_serial, physical, logical, _props)) = reply.body().deserialize::<(
            u32,
            Vec<MutterPhysicalMonitor>,
            Vec<MutterLogicalMonitor>,
            HashMap<String, OwnedValue>,
        )>() {
            let parsed = parse_mutter_display_config_state(&physical, &logical);
            if !parsed.is_empty() {
                return parsed;
            }
        }
    }
    let def = MutterRecordArea::default();
    vec![(
        DisplayInfo {
            display_id: 0,
            name: "GNOME-Primary".into(),
            width: def.width as u32,
            height: def.height as u32,
            refresh_mhz: 60_000,
            primary: true,
            hdr_capable: false,
            virtual_display: false,
        },
        def,
    )]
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

    #[test]
    fn mutter_display_config_parser_extracts_multi_monitor_geometries_and_primary() {
        let mut cur_props = HashMap::new();
        cur_props.insert(
            "is-current".to_owned(),
            OwnedValue::try_from(Value::from(true)).unwrap(),
        );
        let mut mon1_props = HashMap::new();
        mon1_props.insert(
            "display-name".to_owned(),
            OwnedValue::try_from(Value::from("Side 4K")).unwrap(),
        );
        let mut mon2_props = HashMap::new();
        mon2_props.insert(
            "display-name".to_owned(),
            OwnedValue::try_from(Value::from("Main 1440p")).unwrap(),
        );

        let physical: Vec<MutterPhysicalMonitor> = vec![
            (
                (
                    "HDMI-1".into(),
                    "LG".into(),
                    "UltraFine".into(),
                    "S1".into(),
                ),
                vec![(
                    "3840x2160@60".into(),
                    3840,
                    2160,
                    60.0,
                    2.0,
                    vec![1.0, 2.0],
                    cur_props.clone(),
                )],
                mon1_props,
            ),
            (
                ("DP-1".into(), "DELL".into(), "G27".into(), "S2".into()),
                vec![(
                    "2560x1440@144".into(),
                    2560,
                    1440,
                    144.0,
                    1.0,
                    vec![1.0],
                    cur_props,
                )],
                mon2_props,
            ),
        ];

        // Put non-primary monitor first to verify parser promotes primary to display_id 0!
        let logical: Vec<MutterLogicalMonitor> = vec![
            (
                2560,
                0,
                2.0,
                0,
                false,
                vec![(
                    "HDMI-1".into(),
                    "LG".into(),
                    "UltraFine".into(),
                    "S1".into(),
                )],
                HashMap::new(),
            ),
            (
                0,
                0,
                1.0,
                0,
                true,
                vec![("DP-1".into(), "DELL".into(), "G27".into(), "S2".into())],
                HashMap::new(),
            ),
        ];

        let parsed = parse_mutter_display_config_state(&physical, &logical);
        assert_eq!(parsed.len(), 2);
        // Primary monitor promoted to index 0
        assert_eq!(parsed[0].0.display_id, 0);
        assert!(parsed[0].0.primary);
        assert_eq!(parsed[0].0.name, "Main 1440p");
        assert_eq!((parsed[0].0.width, parsed[0].0.height), (2560, 1440));
        assert_eq!(parsed[0].0.refresh_mhz, 144_000);
        assert_eq!(
            (
                parsed[0].1.x,
                parsed[0].1.y,
                parsed[0].1.width,
                parsed[0].1.height
            ),
            (0, 0, 2560, 1440)
        );
        // Secondary HiDPI 2x scaled monitor at x=2560 has logical RecordArea 1920x1080
        assert_eq!(parsed[1].0.display_id, 1);
        assert!(!parsed[1].0.primary);
        assert_eq!(parsed[1].0.name, "Side 4K");
        assert_eq!((parsed[1].0.width, parsed[1].0.height), (3840, 2160));
        assert_eq!(
            (
                parsed[1].1.x,
                parsed[1].1.y,
                parsed[1].1.width,
                parsed[1].1.height
            ),
            (2560, 0, 1920, 1080)
        );
    }
}
