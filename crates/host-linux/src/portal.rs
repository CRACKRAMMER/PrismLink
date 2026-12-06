use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::Arc;

use prismlink_host_core::{HostError, atomic_write_secret};
use prismlink_media_common::DisplayInfo;
use tracing::{debug, info, warn};
use zbus::MatchRule;
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedFd as ZbusOwnedFd, OwnedObjectPath, OwnedValue, Value};

use crate::WaylandSessionBackend;
use crate::session::{AcquiredWaylandSession, DisplayNodeOpener};

const PORTAL_BUS: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const RD_IFACE: &str = "org.freedesktop.portal.RemoteDesktop";
const SC_IFACE: &str = "org.freedesktop.portal.ScreenCast";
const CLIP_IFACE: &str = "org.freedesktop.portal.Clipboard";
const REQ_IFACE: &str = "org.freedesktop.portal.Request";
const SESSION_IFACE: &str = "org.freedesktop.portal.Session";

/// Resolve `$XDG_STATE_HOME/prismlink/portal_restore_token` (fallback `~/.local/state/prismlink/...`).
pub fn portal_restore_token_path() -> PathBuf {
    if let Some(state_home) = std::env::var_os("XDG_STATE_HOME") {
        return PathBuf::from(state_home)
            .join("prismlink")
            .join("portal_restore_token");
    }
    let home = std::env::var_os("HOME").unwrap_or_else(|| ".".into());
    PathBuf::from(home).join(".local/state/prismlink/portal_restore_token")
}

fn load_restore_token() -> Option<String> {
    let path = portal_restore_token_path();
    let raw = std::fs::read_to_string(path).ok()?;
    let trimmed = raw.trim().to_owned();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn save_restore_token_atomic(token: &str) -> Result<(), HostError> {
    let path = portal_restore_token_path();
    atomic_write_secret(&path, token.as_bytes())
}

fn clear_restore_token() {
    let path = portal_restore_token_path();
    let _ = std::fs::remove_file(path);
}

struct PortalSessionGuard {
    conn: zbus::Connection,
    session_handle: OwnedObjectPath,
    rt_handle: tokio::runtime::Handle,
}

impl Drop for PortalSessionGuard {
    fn drop(&mut self) {
        let conn = self.conn.clone();
        let path = self.session_handle.clone();
        self.rt_handle.spawn(async move {
            let _ = conn
                .call_method(Some(PORTAL_BUS), path, Some(SESSION_IFACE), "Close", &())
                .await;
        });
    }
}

/// Combined single-session XDG Desktop Portal flow (prevents double popups!):
/// 1. `RemoteDesktop.CreateSession` -> single `session_handle`
/// 2. `RemoteDesktop.SelectDevices(types=keyboard|pointer, persist_mode=2, restore_token?)`
/// 3. `ScreenCast.SelectSources(types=MONITOR, cursor_mode=Embedded, persist_mode=2, restore_token?)`
/// 4. Single `RemoteDesktop.Start` -> receives BOTH `streams` + rotated `restore_token`
/// 5. Atomic `0600` temp+rename rotation of `restore_token`
/// 6. Self-healing retry: if an old `restore_token` was rejected/revoked, clears it and retries ONCE
/// 7. `ScreenCast.OpenPipeWireRemote` + `RemoteDesktop.ConnectToEIS` -> unified downstream fds!
pub async fn acquire_portal_session() -> Result<AcquiredWaylandSession, HostError> {
    let saved_token = load_restore_token();
    match try_portal_once(saved_token.as_deref()).await {
        Ok(session) => Ok(session),
        Err(err) if saved_token.is_some() => {
            warn!(
                error = %err,
                "Portal session failed with saved restore_token; clearing stale token and retrying silently once"
            );
            clear_restore_token();
            try_portal_once(None).await
        }
        Err(err) => Err(err),
    }
}

async fn try_portal_once(restore_token: Option<&str>) -> Result<AcquiredWaylandSession, HostError> {
    let conn = zbus::Connection::session()
        .await
        .map_err(|e| HostError::Capture(format!("session D-Bus connect failed: {e}")))?;
    let unique_sender = conn
        .unique_name()
        .ok_or_else(|| HostError::Capture("D-Bus connection missing unique name".into()))?
        .as_str()
        .trim_start_matches(':')
        .replace('.', "_");

    let run_nonce: u32 = std::process::id()
        ^ (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos())
            .unwrap_or(1));

    // Step 1: RemoteDesktop.CreateSession (ONE combined session for both input and screencast)
    let create_token = format!("pl_create_{run_nonce}");
    let session_token = format!("pl_sess_{run_nonce}");
    let mut create_opts: HashMap<&str, Value<'_>> = HashMap::new();
    create_opts.insert("handle_token", Value::from(create_token.as_str()));
    create_opts.insert("session_handle_token", Value::from(session_token.as_str()));

    let create_results = call_portal_request(
        &conn,
        &unique_sender,
        &create_token,
        RD_IFACE,
        "CreateSession",
        &(create_opts,),
    )
    .await?;

    let session_handle_str: String = create_results
        .get("session_handle")
        .and_then(|v| String::try_from(v.clone()).ok())
        .ok_or_else(|| HostError::Capture("Portal CreateSession missing session_handle".into()))?;
    let session_handle = OwnedObjectPath::try_from(session_handle_str)
        .map_err(|e| HostError::Capture(format!("invalid session_handle path: {e}")))?;

    // Step 2: RemoteDesktop.SelectDevices (1=KEYBOARD | 2=POINTER = 3, persist_mode = 2)
    let dev_token = format!("pl_dev_{run_nonce}");
    let mut dev_opts: HashMap<&str, Value<'_>> = HashMap::new();
    dev_opts.insert("handle_token", Value::from(dev_token.as_str()));
    dev_opts.insert("types", Value::from(3u32));
    dev_opts.insert("persist_mode", Value::from(2u32));
    if let Some(tok) = restore_token {
        dev_opts.insert("restore_token", Value::from(tok));
    }
    let _ = call_portal_request(
        &conn,
        &unique_sender,
        &dev_token,
        RD_IFACE,
        "SelectDevices",
        &(&session_handle, dev_opts),
    )
    .await?;

    // Step 3: ScreenCast.SelectSources on the SAME session_handle (1=MONITOR, cursor_mode=2 Embedded).
    // IMPORTANT (xdg-desktop-portal spec): in a combined RemoteDesktop+ScreenCast session,
    // `persist_mode` and `restore_token` MUST ONLY be passed on `RemoteDesktop.SelectDevices` above;
    // passing them again to `ScreenCast.SelectSources` fails with `Remote desktop sessions cannot persist`.
    let src_token = format!("pl_src_{run_nonce}");
    let mut src_opts: HashMap<&str, Value<'_>> = HashMap::new();
    src_opts.insert("handle_token", Value::from(src_token.as_str()));
    src_opts.insert("types", Value::from(1u32)); // MONITOR
    src_opts.insert("multiple", Value::from(true));
    src_opts.insert("cursor_mode", Value::from(2u32)); // Embedded
    let _ = call_portal_request(
        &conn,
        &unique_sender,
        &src_token,
        SC_IFACE,
        "SelectSources",
        &(&session_handle, src_opts),
    )
    .await?;

    // Step 3b: Request Portal Clipboard BEFORE RemoteDesktop.Start() (required by xdg-desktop-portal spec).
    let clip_opts: HashMap<&str, Value<'_>> = HashMap::new();
    let _ = conn
        .call_method(
            Some(PORTAL_BUS),
            PORTAL_PATH,
            Some(CLIP_IFACE),
            "RequestClipboard",
            &(&session_handle, clip_opts),
        )
        .await;

    // Step 4: Single RemoteDesktop.Start returning BOTH streams and rotated restore_token!
    let start_token = format!("pl_start_{run_nonce}");
    let mut start_opts: HashMap<&str, Value<'_>> = HashMap::new();
    start_opts.insert("handle_token", Value::from(start_token.as_str()));
    let start_results = call_portal_request(
        &conn,
        &unique_sender,
        &start_token,
        RD_IFACE,
        "Start",
        &(&session_handle, "", start_opts),
    )
    .await?;

    // Rotate restore_token atomically (0600 temp file + rename)
    if let Some(new_token) = start_results
        .get("restore_token")
        .and_then(|v| String::try_from(v.clone()).ok())
        && !new_token.is_empty()
    {
        if let Err(e) = save_restore_token_atomic(&new_token) {
            warn!(error = %e, "failed to atomically persist Portal restore_token");
        } else {
            debug!("atomically rotated XDG Portal restore_token (0600)");
        }
    }

    // Extract PipeWire node_id(s) and dimensions from `streams: a(ua{sv})`
    let parsed_streams = parse_portal_streams_all(&start_results)?;
    let (node_id, width, height) = parsed_streams[0];
    let displays: Vec<DisplayInfo> = parsed_streams
        .iter()
        .enumerate()
        .map(|(idx, &(nid, w, h))| DisplayInfo {
            display_id: idx as u32,
            name: format!("Portal-Display-{} (pw:{nid})", idx + 1),
            width: w,
            height: h,
            refresh_mhz: 60_000,
            primary: idx == 0,
            hdr_capable: false,
            virtual_display: false,
        })
        .collect();
    let extra_nodes: Arc<Vec<u32>> = Arc::new(parsed_streams.iter().map(|s| s.0).collect());
    let display_node_opener: Option<DisplayNodeOpener> = if extra_nodes.len() > 1 {
        let nodes = extra_nodes.clone();
        Some(Arc::new(move |display_id: u32| {
            let nid = *nodes.get(display_id as usize).ok_or_else(|| {
                HostError::Capture(format!("Portal display_id {display_id} out of range"))
            })?;
            Ok((None, nid, Box::new(()) as Box<dyn Send>))
        }))
    } else {
        None
    };

    // Step 5: OpenPipeWireRemote + ConnectToEIS on the single active session
    let empty_opts: HashMap<&str, Value<'_>> = HashMap::new();
    let pw_reply = conn
        .call_method(
            Some(PORTAL_BUS),
            PORTAL_PATH,
            Some(SC_IFACE),
            "OpenPipeWireRemote",
            &(&session_handle, &empty_opts),
        )
        .await
        .map_err(|e| HostError::Capture(format!("Portal OpenPipeWireRemote failed: {e}")))?;
    let pw_zfd: ZbusOwnedFd = pw_reply
        .body()
        .deserialize()
        .map_err(|e| HostError::Capture(format!("deserialize OpenPipeWireRemote fd: {e}")))?;
    let pipewire_fd = OwnedFd::from(pw_zfd);

    let eis_reply = conn
        .call_method(
            Some(PORTAL_BUS),
            PORTAL_PATH,
            Some(RD_IFACE),
            "ConnectToEIS",
            &(&session_handle, &empty_opts),
        )
        .await
        .map_err(|e| HostError::Input(format!("Portal ConnectToEIS failed: {e}")))?;
    let eis_zfd: ZbusOwnedFd = eis_reply
        .body()
        .deserialize()
        .map_err(|e| HostError::Input(format!("deserialize ConnectToEIS fd: {e}")))?;
    let eis_fd = OwnedFd::from(eis_zfd);

    info!(
        pipewire_node_id = node_id,
        width,
        height,
        display_count = displays.len(),
        "Acquired unified P4 XDG Desktop Portal ScreenCast + RemoteDesktop EIS session"
    );

    Ok(AcquiredWaylandSession {
        backend: WaylandSessionBackend::XdgPortalFallback,
        pipewire_fd: Some(pipewire_fd),
        pipewire_node_id: node_id,
        width,
        height,
        displays,
        display_node_opener,
        eis_fd,
        clipboard_session_path: Some(session_handle.clone()),
        _guard: Box::new(PortalSessionGuard {
            conn,
            session_handle,
            rt_handle: tokio::runtime::Handle::current(),
        }),
    })
}

async fn call_portal_request<B: serde::Serialize + zbus::zvariant::DynamicType>(
    conn: &zbus::Connection,
    unique_sender: &str,
    handle_token: &str,
    iface: &str,
    method: &str,
    body: &B,
) -> Result<HashMap<String, OwnedValue>, HostError> {
    let expected_path =
        format!("/org/freedesktop/portal/desktop/request/{unique_sender}/{handle_token}");
    let rule = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface(REQ_IFACE)
        .map_err(|e| HostError::Capture(e.to_string()))?
        .member("Response")
        .map_err(|e| HostError::Capture(e.to_string()))?
        .path(expected_path.as_str())
        .map_err(|e| HostError::Capture(e.to_string()))?
        .build();

    let mut stream = zbus::MessageStream::for_match_rule(rule, conn, Some(4))
        .await
        .map_err(|e| HostError::Capture(format!("D-Bus signal subscribe failed: {e}")))?;

    conn.call_method(Some(PORTAL_BUS), PORTAL_PATH, Some(iface), method, body)
        .await
        .map_err(|e| HostError::Capture(format!("Portal {iface}.{method} call failed: {e}")))?;

    use futures_util::StreamExt;
    if let Some(msg_res) = stream.next().await {
        let msg = msg_res.map_err(|e| HostError::Capture(format!("D-Bus stream error: {e}")))?;
        let (response_code, results): (u32, HashMap<String, OwnedValue>) = msg
            .body()
            .deserialize()
            .map_err(|e| HostError::Capture(format!("Portal Response decode error: {e}")))?;
        if response_code != 0 {
            return Err(HostError::PermissionDenied(format!(
                "Portal {iface}.{method} cancelled or denied (response={response_code})"
            )));
        }
        return Ok(results);
    }

    Err(HostError::Capture(format!(
        "Portal {iface}.{method} Response stream ended unexpectedly"
    )))
}

fn parse_portal_streams_all(
    results: &HashMap<String, OwnedValue>,
) -> Result<Vec<(u32, u32, u32)>, HostError> {
    let streams_val = results
        .get("streams")
        .ok_or_else(|| HostError::Capture("Portal Start response missing `streams`".into()))?;
    let streams: Vec<(u32, HashMap<String, OwnedValue>)> = streams_val
        .clone()
        .try_into()
        .map_err(|e| HostError::Capture(format!("failed to decode Portal streams: {e}")))?;
    if streams.is_empty() {
        return Err(HostError::Capture(
            "Portal Start returned empty streams list".into(),
        ));
    }
    Ok(streams
        .into_iter()
        .map(|(node_id, props)| {
            let (width, height) = props
                .get("size")
                .and_then(|v| {
                    <(i32, i32)>::try_from(v.clone())
                        .ok()
                        .map(|(w, h)| (w.max(320) as u32, h.max(240) as u32))
                        .or_else(|| {
                            <(u32, u32)>::try_from(v.clone())
                                .ok()
                                .map(|(w, h)| (w.max(320), h.max(240)))
                        })
                })
                .unwrap_or((2560, 1440));
            (node_id, width, height)
        })
        .collect())
}

#[cfg(test)]
fn parse_portal_streams(
    results: &HashMap<String, OwnedValue>,
) -> Result<(u32, u32, u32), HostError> {
    Ok(parse_portal_streams_all(results)?[0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_portal_streams_dbus_variant() {
        let mut props: HashMap<String, OwnedValue> = HashMap::new();
        props.insert(
            "size".into(),
            OwnedValue::try_from(Value::from((2560i32, 1600i32))).unwrap(),
        );
        let streams: Vec<(u32, HashMap<String, OwnedValue>)> = vec![(42u32, props)];
        let mut results: HashMap<String, OwnedValue> = HashMap::new();
        results.insert(
            "streams".into(),
            OwnedValue::try_from(Value::from(streams)).unwrap(),
        );

        let (node_id, w, h) = parse_portal_streams(&results).unwrap();
        assert_eq!(node_id, 42);
        assert_eq!(w, 2560);
        assert_eq!(h, 1600);
    }
}
