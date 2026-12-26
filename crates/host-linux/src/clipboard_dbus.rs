use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
    last_remote_written: Mutex<Option<([u8; 32], Instant)>>,
    next_offer_id: AtomicU64,
}

impl DbusClipboardShared {
    fn mark_remote_written(&self, hash: [u8; 32]) {
        *self.last_remote_written.lock().unwrap() = Some((hash, Instant::now()));
    }

    fn is_recent_remote_echo(&self, hash: [u8; 32]) -> bool {
        let guard = self.last_remote_written.lock().unwrap();
        guard
            .as_ref()
            .is_some_and(|(h, at)| *h == hash && at.elapsed() <= Duration::from_secs(3))
    }

    fn publish_local_snapshot(&self, mime_type: &str, data: Bytes) {
        if data.is_empty() {
            return;
        }
        let hash = sha256_bytes(&data);
        if self.is_recent_remote_echo(hash) {
            return;
        }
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
            last_remote_written: Mutex::new(None),
            next_offer_id: AtomicU64::new(1),
        });
        let listener_task = match &active_mode {
            DbusClipboardMode::GnomeMutter { session_path }
            | DbusClipboardMode::XdgPortal { session_path } => conn.as_ref().map(|c| {
                let c_bg = c.clone();
                let mode_bg = active_mode.clone();
                let session_bg = session_path.clone();
                let shared_bg = shared.clone();
                tokio::spawn(async move {
                    run_dbus_signal_loop(c_bg, mode_bg, session_bg, shared_bg).await;
                })
            }),
            DbusClipboardMode::CommandLineFallback => {
                let shared_bg = shared.clone();
                Some(tokio::spawn(async move {
                    run_cli_clipboard_watcher(shared_bg).await;
                }))
            }
        };
        Ok(Self {
            mode: active_mode,
            conn,
            shared,
            listener_task,
        })
    }

    /// Synchronously set UTF-8 text into the fallback clipboard (used by EIS CJK/long-text paste
    /// on GNOME/Portal/wlroots/X11 hosts when `ext-data-control-v1` is unavailable).
    pub fn set_direct_utf8_for_paste(&self, text: String) {
        self.shared
            .mark_remote_written(sha256_bytes(text.as_bytes()));
        let _ = write_cli_clipboard("text/plain;charset=utf-8", text.as_bytes());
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

        // Best-effort lazy pull + wl-copy / xclip fallback for compositors without ext-data-control-v1
        if let Some(first_mime) = preferred.first()
            && offer
                .formats
                .iter()
                .find(|f| f.mime_type == *first_mime)
                .is_some_and(|f| f.byte_len <= 8 * 1024 * 1024)
            && let Ok(bytes) = fetcher.fetch_mime(offer.offer_id, first_mime).await
        {
            self.shared.mark_remote_written(sha256_bytes(&bytes));
            let mime_owned = first_mime.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if let Err(err) = write_cli_clipboard(&mime_owned, &bytes) {
                    warn!(%err, "wl-copy/xclip unavailable for fallback clipboard write");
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
        tokio::task::spawn_blocking(move || read_cli_clipboard(&mime_owned))
            .await
            .map_err(|e| HostError::Clipboard(format!("cli clipboard read task failed: {e}")))?
    }

    fn subscribe_local_changes(&self) -> broadcast::Receiver<ClipboardOfferMeta> {
        self.shared.changes_tx.subscribe()
    }
}

fn has_wayland_display() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
}

fn has_x11_display() -> bool {
    std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty())
}

fn write_cli_clipboard(mime_type: &str, bytes: &[u8]) -> Result<(), String> {
    if has_wayland_display()
        && let Ok(mut child) = std::process::Command::new("wl-copy")
            .args(["--type", mime_type])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(bytes);
        }
        let _ = child.wait();
        return Ok(());
    }
    if has_x11_display() {
        let target = if mime_type.starts_with("text/plain") {
            "UTF8_STRING"
        } else {
            mime_type
        };
        if let Ok(mut child) = std::process::Command::new("xclip")
            .args(["-selection", "clipboard", "-t", target, "-i"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(bytes);
            }
            let _ = child.wait();
            return Ok(());
        }
    }
    Err("neither wl-copy nor xclip succeeded".into())
}

fn read_bounded_stdout(mut child: std::process::Child, label: &str) -> Result<Bytes, HostError> {
    let Some(stdout) = child.stdout.take() else {
        let _ = child.wait();
        return Err(HostError::Clipboard(format!("{label} stdout unavailable")));
    };
    let mut buf = Vec::new();
    std::io::Read::take(stdout, (MAX_WL_PASTE_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(HostError::Io)?;
    let status = child.wait().map_err(HostError::Io)?;
    if buf.len() > MAX_WL_PASTE_BYTES {
        return Err(HostError::Clipboard(format!(
            "{label} output exceeded {}B cap",
            MAX_WL_PASTE_BYTES
        )));
    }
    if !status.success() {
        return Err(HostError::Clipboard(format!("{label} returned non-zero")));
    }
    Ok(Bytes::from(buf))
}

fn cli_list_mimes_wayland() -> Option<Vec<String>> {
    let out = std::process::Command::new("wl-paste")
        .arg("--list-types")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|l| l.trim().to_owned())
            .filter(|l| !l.is_empty())
            .collect(),
    )
}

fn cli_list_mimes_x11() -> Option<Vec<String>> {
    let out = std::process::Command::new("xclip")
        .args(["-selection", "clipboard", "-o", "-t", "TARGETS"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .map(|l| l.trim().to_owned())
            .filter(|l| !l.is_empty())
            .collect(),
    )
}

fn read_cli_clipboard(mime_type: &str) -> Result<Bytes, HostError> {
    if has_wayland_display()
        && let Some(types) = cli_list_mimes_wayland()
    {
        if is_sensitive_clipboard_metadata(&ClipboardOsMetadata {
            format_names: types,
            android_is_sensitive: false,
            windows_can_include_in_history: None,
        }) {
            return Err(HostError::Clipboard(
                "sensitive clipboard selection skipped".into(),
            ));
        }
        let child = std::process::Command::new("wl-paste")
            .args(["--no-newline", "--type", mime_type])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| HostError::Clipboard(format!("wl-paste unavailable: {e}")))?;
        return read_bounded_stdout(child, "wl-paste");
    }
    if has_x11_display() {
        if let Some(types) = cli_list_mimes_x11()
            && is_sensitive_clipboard_metadata(&ClipboardOsMetadata {
                format_names: types,
                android_is_sensitive: false,
                windows_can_include_in_history: None,
            })
        {
            return Err(HostError::Clipboard(
                "sensitive clipboard selection skipped".into(),
            ));
        }
        let target = if mime_type.starts_with("text/plain") {
            "UTF8_STRING"
        } else {
            mime_type
        };
        let child = std::process::Command::new("xclip")
            .args(["-selection", "clipboard", "-o", "-t", target])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| HostError::Clipboard(format!("xclip unavailable: {e}")))?;
        return read_bounded_stdout(child, "xclip");
    }
    Err(HostError::Clipboard(
        "no Wayland/X11 CLI clipboard tool available".into(),
    ))
}

fn capture_cli_selection_snapshot(shared: &DbusClipboardShared, last_hash: &mut Option<[u8; 32]>) {
    let mimes = if has_wayland_display() {
        cli_list_mimes_wayland()
    } else if has_x11_display() {
        cli_list_mimes_x11()
    } else {
        None
    };
    let Some(types) = mimes else {
        return;
    };
    if is_sensitive_clipboard_metadata(&ClipboardOsMetadata {
        format_names: types.clone(),
        android_is_sensitive: false,
        windows_can_include_in_history: None,
    }) {
        debug!("skipping sensitive Linux CLI clipboard selection");
        return;
    }
    let normalized_types: Vec<String> = types
        .iter()
        .map(|t| {
            if t == "UTF8_STRING" {
                "text/plain;charset=utf-8".to_owned()
            } else {
                t.clone()
            }
        })
        .collect();
    let preferred = DbusSessionClipboardBackend::select_preferred_mime_types(&normalized_types);
    let Some(mime) = preferred.first() else {
        return;
    };
    let Ok(bytes) = read_cli_clipboard(mime) else {
        return;
    };
    if bytes.is_empty() {
        return;
    }
    let hash = sha256_bytes(&bytes);
    if *last_hash == Some(hash) {
        return;
    }
    *last_hash = Some(hash);
    shared.publish_local_snapshot(mime, bytes);
}

async fn run_cli_clipboard_watcher(shared: Arc<DbusClipboardShared>) {
    // Prefer event-driven `wl-paste --watch` on Wayland (GNOME Mutter without ext-data-control);
    // fall back to gentle 750ms polling on X11 via `xclip`.
    if has_wayland_display() {
        use tokio::io::{AsyncBufReadExt, BufReader};
        if let Ok(mut child) = tokio::process::Command::new("wl-paste")
            .args(["--watch", "echo", "changed"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            && let Some(stdout) = child.stdout.take()
        {
            info!("Linux GNOME/Wayland outbound clipboard watcher active via wl-paste --watch");
            let mut lines = BufReader::new(stdout).lines();
            let last_hash = Arc::new(Mutex::new(None::<[u8; 32]>));
            // Seed initial selection without broadcasting startup contents.
            {
                let lh = last_hash.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    if let Some(types) = cli_list_mimes_wayland() {
                        let pref = DbusSessionClipboardBackend::select_preferred_mime_types(&types);
                        if let Some(m) = pref.first()
                            && let Ok(b) = read_cli_clipboard(m)
                            && !b.is_empty()
                        {
                            *lh.lock().unwrap() = Some(sha256_bytes(&b));
                        }
                    }
                })
                .await;
            }
            while let Ok(Some(_)) = lines.next_line().await {
                let s = shared.clone();
                let lh = last_hash.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    let mut guard = lh.lock().unwrap();
                    capture_cli_selection_snapshot(&s, &mut guard);
                })
                .await;
            }
            return;
        }
    }

    if !has_x11_display() {
        return;
    }
    // X11 fallback watcher via `xclip` (seed baseline without emitting startup clipboard).
    let last_hash = Arc::new(Mutex::new(None::<[u8; 32]>));
    {
        let lh = last_hash.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Some(types) = cli_list_mimes_x11() {
                let norm: Vec<String> = types
                    .iter()
                    .map(|t| {
                        if t == "UTF8_STRING" {
                            "text/plain;charset=utf-8".to_owned()
                        } else {
                            t.clone()
                        }
                    })
                    .collect();
                let pref = DbusSessionClipboardBackend::select_preferred_mime_types(&norm);
                if let Some(m) = pref.first()
                    && let Ok(b) = read_cli_clipboard(m)
                    && !b.is_empty()
                {
                    *lh.lock().unwrap() = Some(sha256_bytes(&b));
                }
            }
        })
        .await;
    }
    loop {
        tokio::time::sleep(Duration::from_millis(750)).await;
        let s = shared.clone();
        let lh = last_hash.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let mut guard = lh.lock().unwrap();
            capture_cli_selection_snapshot(&s, &mut guard);
        })
        .await;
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
