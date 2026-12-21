use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use futures_util::StreamExt;
use prismlink_host_core::{ClipboardBackend, ClipboardLazyFetcher, HostError};
use prismlink_media_common::{
    ClipboardFormatMeta, ClipboardOfferMeta, ClipboardOsMetadata, is_sensitive_clipboard_metadata,
    sha256_bytes,
};
use tokio::sync::broadcast;
use tracing::{debug, info, warn};
use zbus::zvariant::{OwnedFd as ZbusOwnedFd, OwnedObjectPath, OwnedValue, Value};

const MAX_WL_PASTE_BYTES: usize = 32 * 1024 * 1024;

const PORTAL_BUS: &str = "org.freedesktop.portal.Desktop";
const PORTAL_PATH: &str = "/org/freedesktop/portal/desktop";
const PORTAL_CLIP_IFACE: &str = "org.freedesktop.portal.Clipboard";

const MUTTER_RD_BUS: &str = "org.gnome.Mutter.RemoteDesktop";
const MUTTER_RD_SESSION_IFACE: &str = "org.gnome.Mutter.RemoteDesktop.Session";

/// D-Bus clipboard backend target mode (P2 GNOME Mutter built-in D-Bus clipboard OR P4 XDG Portal Clipboard).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DbusClipboardMode {
    GnomeMutter {
        session_path: OwnedObjectPath,
    },
    XdgPortal {
        session_path: OwnedObjectPath,
    },
    /// Generic wl-copy / wl-paste / xclip fallback when neither ext-data-control nor session D-Bus clipboard is bound.
    CommandLineFallback,
}

struct CachedLocalItem {
    mime_type: String,
    data: Bytes,
}

type PendingRemoteOffer = Option<(ClipboardOfferMeta, Arc<dyn ClipboardLazyFetcher>)>;

struct DbusClipboardShared {
    changes_tx: broadcast::Sender<ClipboardOfferMeta>,
    remote_cache: Mutex<PendingRemoteOffer>,
    local_cache: Mutex<Option<CachedLocalItem>>,
    next_offer_id: AtomicU64,
}

impl DbusClipboardShared {
    fn publish_local_snapshot(&self, mime_type: &str, data: Bytes) {
        if data.is_empty() {
            return;
        }
        let hash = sha256_bytes(&data);
        let byte_len = data.len() as u64;
        *self.local_cache.lock().unwrap() = Some(CachedLocalItem {
            mime_type: mime_type.to_owned(),
            data,
        });
        let offer_id = self.next_offer_id.fetch_add(1, Ordering::Relaxed);
        let _ = self.changes_tx.send(ClipboardOfferMeta {
            offer_id,
            sha256_hash: hash,
            formats: vec![ClipboardFormatMeta {
                mime_type: mime_type.to_owned(),
                byte_len,
            }],
        });
    }
}

/// Fallback Linux `ClipboardBackend` for GNOME Mutter (`org.gnome.Mutter.RemoteDesktop.Session`)
/// and XDG Portal (`org.freedesktop.portal.Clipboard`) when `ext-data-control-v1` is not advertised.
pub struct DbusSessionClipboardBackend {
    mode: DbusClipboardMode,
    conn: Option<zbus::Connection>,
    shared: Arc<DbusClipboardShared>,
    listener_task: Option<tokio::task::JoinHandle<()>>,
}

impl Drop for DbusSessionClipboardBackend {
    fn drop(&mut self) {
        if let Some(t) = self.listener_task.take() {
            t.abort();
        }
    }
}

impl DbusSessionClipboardBackend {
    /// Construct a D-Bus clipboard backend targeting a live GNOME Mutter or XDG Portal session,
    /// or falling back to Wayland/X11 clipboard helper tools when running headless/non-ext-data-control.
    pub async fn connect(mode: DbusClipboardMode) -> Result<Self, HostError> {
        let (conn, active_mode) = match &mode {
            DbusClipboardMode::GnomeMutter { session_path } => {
                let c = zbus::Connection::session().await.map_err(|e| {
                    HostError::Clipboard(format!("D-Bus connect for Mutter clipboard failed: {e}"))
                })?;
                let opts: HashMap<&str, Value<'_>> = HashMap::new();
                let _ = c
                    .call_method(
                        Some(MUTTER_RD_BUS),
                        session_path,
                        Some(MUTTER_RD_SESSION_IFACE),
                        "EnableClipboard",
                        &(opts,),
                    )
                    .await;
                info!(path = %session_path, "Enabled GNOME Mutter D-Bus clipboard bridge");
                (Some(c), mode)
            }
            DbusClipboardMode::XdgPortal { session_path } => {
                let c = zbus::Connection::session().await.map_err(|e| {
                    HostError::Clipboard(format!("D-Bus connect for Portal clipboard failed: {e}"))
                })?;
                let opts: HashMap<&str, Value<'_>> = HashMap::new();
                let _ = c
                    .call_method(
                        Some(PORTAL_BUS),
                        PORTAL_PATH,
                        Some(PORTAL_CLIP_IFACE),
                        "RequestClipboard",
                        &(session_path, opts),
                    )
                    .await;
                info!(path = %session_path, "Enabled XDG Portal D-Bus clipboard bridge");
                (Some(c), mode)
            }
            DbusClipboardMode::CommandLineFallback => {
                let c = zbus::Connection::session().await.ok();
                (c, DbusClipboardMode::CommandLineFallback)
            }
        };

        let (changes_tx, _) = broadcast::channel(32);
        let shared = Arc::new(DbusClipboardShared {
            changes_tx,
            remote_cache: Mutex::new(None),
            local_cache: Mutex::new(None),
            next_offer_id: AtomicU64::new(1),
        });
        let listener_task = conn.as_ref().and_then(|c| match &active_mode {
            DbusClipboardMode::GnomeMutter { session_path }
            | DbusClipboardMode::XdgPortal { session_path } => {
                let c_bg = c.clone();
                let mode_bg = active_mode.clone();
                let session_bg = session_path.clone();
                let shared_bg = shared.clone();
                Some(tokio::spawn(async move {
                    run_dbus_signal_loop(c_bg, mode_bg, session_bg, shared_bg).await;
                }))
            }
            DbusClipboardMode::CommandLineFallback => None,
        });
        Ok(Self {
            mode: active_mode,
            conn,
            shared,
            listener_task,
        })
    }

    /// Synchronously set UTF-8 text into the fallback clipboard (used by EIS CJK/long-text paste
    /// on GNOME/Portal/wlroots hosts when `ext-data-control-v1` is unavailable).
    pub fn set_direct_utf8_for_paste(&self, text: String) {
        if let Ok(mut child) = std::process::Command::new("wl-copy")
            .args(["--type", "text/plain;charset=utf-8"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let _ = child.wait();
        }
    }

    /// Parse and filter supported MIME types in preferred order (UTF-8 text & lossless PNG).
    pub fn select_preferred_mime_types(available: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        for want in ["image/png", "text/plain;charset=utf-8", "text/plain"] {
            if available.iter().any(|m| m.eq_ignore_ascii_case(want)) {
                out.push(want.to_owned());
            }
        }
        out
    }

    /// Record a locally read clipboard payload and broadcast a lightweight SHA-256 offer.
    pub fn publish_local_snapshot(&self, mime_type: &str, data: Bytes) {
        self.shared.publish_local_snapshot(mime_type, data);
    }

    async fn read_dbus_selection_fd(
        conn: &zbus::Connection,
        bus: &str,
        path: &OwnedObjectPath,
        iface: &str,
        mime_type: &str,
    ) -> Result<Bytes, HostError> {
        let reply = conn
            .call_method(Some(bus), path, Some(iface), "SelectionRead", &(mime_type,))
            .await
            .map_err(|e| HostError::Clipboard(format!("D-Bus SelectionRead failed: {e}")))?;
        let zfd: ZbusOwnedFd = reply
            .body()
            .deserialize()
            .map_err(|e| HostError::Clipboard(format!("D-Bus SelectionRead fd decode: {e}")))?;
        let owned = OwnedFd::from(zfd);
        tokio::task::spawn_blocking(move || {
            let mut file = std::fs::File::from(owned);
            let mut buf = Vec::new();
            std::io::Read::by_ref(&mut file)
                .take(MAX_WL_PASTE_BYTES as u64)
                .read_to_end(&mut buf)
                .map_err(HostError::Io)?;
            Ok(Bytes::from(buf))
        })
        .await
        .map_err(|e| HostError::Clipboard(format!("SelectionRead task failed: {e}")))?
    }
}

async fn run_dbus_signal_loop(
    conn: zbus::Connection,
    mode: DbusClipboardMode,
    session_path: OwnedObjectPath,
    shared: Arc<DbusClipboardShared>,
) {
    let iface = match mode {
        DbusClipboardMode::GnomeMutter { .. } => MUTTER_RD_SESSION_IFACE,
        DbusClipboardMode::XdgPortal { .. } => PORTAL_CLIP_IFACE,
        DbusClipboardMode::CommandLineFallback => return,
    };
    let rule = match zbus::MatchRule::builder()
        .msg_type(zbus::message::Type::Signal)
        .interface(iface)
    {
        Ok(b) => b.build(),
        Err(_) => return,
    };
    let Ok(mut stream) = zbus::MessageStream::for_match_rule(rule, &conn, Some(32)).await else {
        return;
    };

    while let Some(Ok(msg)) = stream.next().await {
        let hdr = msg.header();
        let member = hdr.member().map(|m| m.as_str()).unwrap_or("");
        match (&mode, member) {
            (DbusClipboardMode::GnomeMutter { .. }, "SelectionOwnerChanged") => {
                if hdr.path().map(|p| p.as_str()) != Some(session_path.as_str()) {
                    continue;
                }
                let Ok(opts) = msg.body().deserialize::<HashMap<String, OwnedValue>>() else {
                    continue;
                };
                handle_owner_changed(&conn, &mode, &session_path, &opts, &shared).await;
            }
            (DbusClipboardMode::XdgPortal { .. }, "SelectionOwnerChanged") => {
                let Ok((sig_path, opts)) = msg
                    .body()
                    .deserialize::<(OwnedObjectPath, HashMap<String, OwnedValue>)>()
                else {
                    continue;
                };
                if sig_path != session_path {
                    continue;
                }
                handle_owner_changed(&conn, &mode, &session_path, &opts, &shared).await;
            }
            (DbusClipboardMode::GnomeMutter { .. }, "SelectionTransfer") => {
                if hdr.path().map(|p| p.as_str()) != Some(session_path.as_str()) {
                    continue;
                }
                if let Ok((mime_type, serial)) = msg.body().deserialize::<(String, u32)>() {
                    handle_selection_transfer(
                        &conn,
                        &mode,
                        &session_path,
                        &mime_type,
                        serial,
                        &shared,
                    )
                    .await;
                }
            }
            (DbusClipboardMode::XdgPortal { .. }, "SelectionTransfer") => {
                if let Ok((sig_path, mime_type, serial)) =
                    msg.body().deserialize::<(OwnedObjectPath, String, u32)>()
                    && sig_path == session_path
                {
                    handle_selection_transfer(
                        &conn,
                        &mode,
                        &session_path,
                        &mime_type,
                        serial,
                        &shared,
                    )
                    .await;
                }
            }
            _ => {}
        }
    }
}

async fn handle_owner_changed(
    conn: &zbus::Connection,
    mode: &DbusClipboardMode,
    session_path: &OwnedObjectPath,
    opts: &HashMap<String, OwnedValue>,
    shared: &Arc<DbusClipboardShared>,
) {
    let is_owner = opts
        .get("session-is-owner")
        .or_else(|| opts.get("session_is_owner"))
        .and_then(|v| bool::try_from(v.clone()).ok())
        .unwrap_or(false);
    if is_owner {
        return;
    }
    let mimes: Vec<String> = opts
        .get("mime-types")
        .or_else(|| opts.get("mime_types"))
        .and_then(|v| Vec::<String>::try_from(v.clone()).ok())
        .unwrap_or_default();
    if is_sensitive_clipboard_metadata(&ClipboardOsMetadata {
        format_names: mimes.clone(),
        android_is_sensitive: false,
        windows_can_include_in_history: None,
    }) {
        debug!("skipping sensitive Linux DBus clipboard selection");
        return;
    }
    let Some(first_mime) = DbusSessionClipboardBackend::select_preferred_mime_types(&mimes)
        .into_iter()
        .next()
    else {
        return;
    };
    let read_res = match mode {
        DbusClipboardMode::GnomeMutter { .. } => {
            DbusSessionClipboardBackend::read_dbus_selection_fd(
                conn,
                MUTTER_RD_BUS,
                session_path,
                MUTTER_RD_SESSION_IFACE,
                &first_mime,
            )
            .await
        }
        DbusClipboardMode::XdgPortal { .. } => {
            let reply = conn
                .call_method(
                    Some(PORTAL_BUS),
                    PORTAL_PATH,
                    Some(PORTAL_CLIP_IFACE),
                    "SelectionRead",
                    &(session_path, first_mime.as_str()),
                )
                .await;
            match reply.and_then(|r| r.body().deserialize::<ZbusOwnedFd>()) {
                Ok(zfd) => {
                    let owned = OwnedFd::from(zfd);
                    tokio::task::spawn_blocking(move || {
                        let mut file = std::fs::File::from(owned);
                        let mut buf = Vec::new();
                        std::io::Read::by_ref(&mut file)
                            .take(MAX_WL_PASTE_BYTES as u64)
                            .read_to_end(&mut buf)
                            .map_err(HostError::Io)?;
                        Ok(Bytes::from(buf))
                    })
                    .await
                    .unwrap_or_else(|e| {
                        Err(HostError::Clipboard(format!("SelectionRead task: {e}")))
                    })
                }
                Err(e) => Err(HostError::Clipboard(format!(
                    "Portal SelectionRead failed: {e}"
                ))),
            }
        }
        DbusClipboardMode::CommandLineFallback => return,
    };
    if let Ok(data) = read_res {
        shared.publish_local_snapshot(&first_mime, data);
    }
}

async fn handle_selection_transfer(
    conn: &zbus::Connection,
    mode: &DbusClipboardMode,
    session_path: &OwnedObjectPath,
    mime_type: &str,
    serial: u32,
    shared: &Arc<DbusClipboardShared>,
) {
    let remote = shared.remote_cache.lock().unwrap().clone();
    let fetched = if let Some((offer, fetcher)) = remote {
        tokio::time::timeout(
            Duration::from_secs(5),
            fetcher.fetch_mime(offer.offer_id, mime_type),
        )
        .await
        .ok()
        .and_then(Result::ok)
    } else {
        None
    };

    match mode {
        DbusClipboardMode::GnomeMutter { .. } => {
            let write_fd = conn
                .call_method(
                    Some(MUTTER_RD_BUS),
                    session_path,
                    Some(MUTTER_RD_SESSION_IFACE),
                    "SelectionWrite",
                    &(serial,),
                )
                .await
                .and_then(|r| r.body().deserialize::<ZbusOwnedFd>());
            let ok = if let (Ok(zfd), Some(bytes)) = (write_fd, fetched) {
                let owned = OwnedFd::from(zfd);
                tokio::task::spawn_blocking(move || {
                    let mut f = std::fs::File::from(owned);
                    f.write_all(&bytes).is_ok()
                })
                .await
                .unwrap_or(false)
            } else {
                false
            };
            let _ = conn
                .call_method(
                    Some(MUTTER_RD_BUS),
                    session_path,
                    Some(MUTTER_RD_SESSION_IFACE),
                    "SelectionWriteDone",
                    &(serial, ok),
                )
                .await;
        }
        DbusClipboardMode::XdgPortal { .. } => {
            let write_fd = conn
                .call_method(
                    Some(PORTAL_BUS),
                    PORTAL_PATH,
                    Some(PORTAL_CLIP_IFACE),
                    "SelectionWrite",
                    &(session_path, serial),
                )
                .await
                .and_then(|r| r.body().deserialize::<ZbusOwnedFd>());
            let ok = if let (Ok(zfd), Some(bytes)) = (write_fd, fetched) {
                let owned = OwnedFd::from(zfd);
                tokio::task::spawn_blocking(move || {
                    let mut f = std::fs::File::from(owned);
                    f.write_all(&bytes).is_ok()
                })
                .await
                .unwrap_or(false)
            } else {
                false
            };
            let _ = conn
                .call_method(
                    Some(PORTAL_BUS),
                    PORTAL_PATH,
                    Some(PORTAL_CLIP_IFACE),
                    "SelectionWriteDone",
                    &(session_path, serial, ok),
                )
                .await;
        }
        DbusClipboardMode::CommandLineFallback => {}
    }
}

#[async_trait]
impl ClipboardBackend for DbusSessionClipboardBackend {
    async fn advertise_remote_offer(
        &self,
        offer: ClipboardOfferMeta,
        fetcher: Arc<dyn ClipboardLazyFetcher>,
    ) -> Result<(), HostError> {
        let mimes: Vec<String> = offer.formats.iter().map(|f| f.mime_type.clone()).collect();
        let preferred = Self::select_preferred_mime_types(&mimes);
        *self.shared.remote_cache.lock().unwrap() = Some((offer.clone(), fetcher.clone()));

        if let Some(conn) = &self.conn {
            match &self.mode {
                DbusClipboardMode::GnomeMutter { session_path } => {
                    let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                    let mime_refs: Vec<&str> = preferred.iter().map(String::as_str).collect();
                    opts.insert("mime-types", Value::from(mime_refs));
                    if let Err(e) = conn
                        .call_method(
                            Some(MUTTER_RD_BUS),
                            session_path,
                            Some(MUTTER_RD_SESSION_IFACE),
                            "SetSelection",
                            &(opts,),
                        )
                        .await
                    {
                        debug!(error = %e, "Mutter D-Bus SetSelection degraded");
                    }
                    return Ok(());
                }
                DbusClipboardMode::XdgPortal { session_path } => {
                    let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                    let mime_refs: Vec<&str> = preferred.iter().map(String::as_str).collect();
                    opts.insert("mime_types", Value::from(mime_refs));
                    if let Err(e) = conn
                        .call_method(
                            Some(PORTAL_BUS),
                            PORTAL_PATH,
                            Some(PORTAL_CLIP_IFACE),
                            "SetSelection",
                            &(session_path, opts),
                        )
                        .await
                    {
                        debug!(error = %e, "Portal D-Bus SetSelection degraded");
                    }
                    return Ok(());
                }
                DbusClipboardMode::CommandLineFallback => {}
            }
        }

        // Best-effort lazy pull + wl-copy fallback for compositors without ext-data-control-v1
        if let Some(first_mime) = preferred.first()
            && offer
                .formats
                .iter()
                .find(|f| f.mime_type == *first_mime)
                .is_some_and(|f| f.byte_len <= 8 * 1024 * 1024)
            && let Ok(bytes) = fetcher.fetch_mime(offer.offer_id, first_mime).await
        {
            let mime_owned = first_mime.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Ok(mut child) = std::process::Command::new("wl-copy")
                    .args(["--type", &mime_owned])
                    .stdin(std::process::Stdio::piped())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                {
                    if let Some(mut stdin) = child.stdin.take() {
                        let _ = stdin.write_all(&bytes);
                    }
                    let _ = child.wait();
                } else {
                    warn!("wl-copy not found for D-Bus fallback clipboard");
                }
            })
            .await;
        }
        Ok(())
    }

    async fn read_local_mime(&self, mime_type: &str) -> Result<Bytes, HostError> {
        if let Some(cached) = self.shared.local_cache.lock().unwrap().as_ref()
            && cached.mime_type.eq_ignore_ascii_case(mime_type)
        {
            return Ok(cached.data.clone());
        }
        if let Some(conn) = &self.conn {
            match &self.mode {
                DbusClipboardMode::GnomeMutter { session_path } => {
                    return Self::read_dbus_selection_fd(
                        conn,
                        MUTTER_RD_BUS,
                        session_path,
                        MUTTER_RD_SESSION_IFACE,
                        mime_type,
                    )
                    .await;
                }
                DbusClipboardMode::XdgPortal { session_path } => {
                    let reply = conn
                        .call_method(
                            Some(PORTAL_BUS),
                            PORTAL_PATH,
                            Some(PORTAL_CLIP_IFACE),
                            "SelectionRead",
                            &(session_path, mime_type),
                        )
                        .await
                        .map_err(|e| {
                            HostError::Clipboard(format!("Portal SelectionRead failed: {e}"))
                        })?;
                    let zfd: ZbusOwnedFd = reply.body().deserialize().map_err(|e| {
                        HostError::Clipboard(format!("Portal SelectionRead fd decode: {e}"))
                    })?;
                    let owned = OwnedFd::from(zfd);
                    return tokio::task::spawn_blocking(move || {
                        let mut file = std::fs::File::from(owned);
                        let mut buf = Vec::new();
                        std::io::Read::by_ref(&mut file)
                            .take(32 * 1024 * 1024)
                            .read_to_end(&mut buf)
                            .map_err(HostError::Io)?;
                        Ok(Bytes::from(buf))
                    })
                    .await
                    .map_err(|e| HostError::Clipboard(format!("SelectionRead task: {e}")))?;
                }
                DbusClipboardMode::CommandLineFallback => {}
            }
        }
        let mime_owned = mime_type.to_owned();
        tokio::task::spawn_blocking(move || {
            // Mandatory password-manager sensitivity guard before reading via wl-paste.
            if let Ok(list_out) = std::process::Command::new("wl-paste")
                .arg("--list-types")
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output()
                && list_out.status.success()
            {
                let types: Vec<String> = String::from_utf8_lossy(&list_out.stdout)
                    .lines()
                    .map(|l| l.trim().to_owned())
                    .filter(|l| !l.is_empty())
                    .collect();
                if is_sensitive_clipboard_metadata(&ClipboardOsMetadata {
                    format_names: types,
                    android_is_sensitive: false,
                    windows_can_include_in_history: None,
                }) {
                    return Err(HostError::Clipboard(
                        "sensitive clipboard selection skipped".into(),
                    ));
                }
            }
            let mut child = std::process::Command::new("wl-paste")
                .args(["--no-newline", "--type", &mime_owned])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::null())
                .spawn()
                .map_err(|e| HostError::Clipboard(format!("wl-paste unavailable: {e}")))?;
            let Some(stdout) = child.stdout.take() else {
                let _ = child.wait();
                return Err(HostError::Clipboard("wl-paste stdout unavailable".into()));
            };
            let mut buf = Vec::new();
            std::io::Read::take(stdout, (MAX_WL_PASTE_BYTES + 1) as u64)
                .read_to_end(&mut buf)
                .map_err(HostError::Io)?;
            let status = child.wait().map_err(HostError::Io)?;
            if buf.len() > MAX_WL_PASTE_BYTES {
                return Err(HostError::Clipboard(format!(
                    "wl-paste output exceeded {}B cap",
                    MAX_WL_PASTE_BYTES
                )));
            }
            if !status.success() {
                return Err(HostError::Clipboard("wl-paste returned non-zero".into()));
            }
            Ok(Bytes::from(buf))
        })
        .await
        .map_err(|e| HostError::Clipboard(format!("wl-paste task failed: {e}")))?
    }

    fn subscribe_local_changes(&self) -> broadcast::Receiver<ClipboardOfferMeta> {
        self.shared.changes_tx.subscribe()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dbus_clipboard_selects_supported_mimes_in_priority_order() {
        let mimes = vec![
            "text/html".to_owned(),
            "text/plain;charset=utf-8".to_owned(),
            "image/png".to_owned(),
            "application/octet-stream".to_owned(),
        ];
        let picked = DbusSessionClipboardBackend::select_preferred_mime_types(&mimes);
        assert_eq!(picked, vec!["image/png", "text/plain;charset=utf-8"]);
    }
}
