use std::collections::{HashMap, VecDeque};
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use crossbeam_channel::{Receiver, Sender, TryRecvError};
use prismlink_host_core::{ClipboardBackend, ClipboardLazyFetcher, HostError};
use prismlink_media_common::{
    ClipboardFormatMeta, ClipboardOfferMeta, ClipboardOsMetadata, is_sensitive_clipboard_metadata,
    sha256_bytes,
};
use tokio::sync::broadcast;
use tracing::{debug, info, warn};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
use wayland_protocols::ext::data_control::v1::client::{
    ext_data_control_device_v1::{self, ExtDataControlDeviceV1},
    ext_data_control_manager_v1::ExtDataControlManagerV1,
    ext_data_control_offer_v1::{self, ExtDataControlOfferV1},
    ext_data_control_source_v1::{self, ExtDataControlSourceV1},
};

const MAX_LOCAL_CLIPBOARD_BYTES: usize = 16 * 1024 * 1024;
const PIPE_IO_TIMEOUT: Duration = Duration::from_secs(5);
const LOCAL_READ_TIMEOUT: Duration = Duration::from_millis(1500);

enum ClipCmd {
    AdvertiseRemote {
        offer: ClipboardOfferMeta,
        fetcher: Arc<dyn ClipboardLazyFetcher>,
    },
    SetDirectUtf8(String),
    Shutdown,
}

struct ActiveRemoteSource {
    source: ExtDataControlSourceV1,
    offer_id: u64,
    fetcher: Arc<dyn ClipboardLazyFetcher>,
}

struct DirectUtf8Source {
    source: ExtDataControlSourceV1,
    utf8_bytes: Bytes,
}

struct ClipReadJob {
    read_fd: OwnedFd,
    offer_id: u64,
    mime: String,
}

type RecentHashRing = Arc<Mutex<VecDeque<([u8; 32], Instant)>>>;

struct WaylandClipState {
    seat: Option<wl_seat::WlSeat>,
    manager: Option<ExtDataControlManagerV1>,
    device: Option<ExtDataControlDeviceV1>,
    pending_offers: HashMap<u32, Vec<String>>,
    active_remote: Option<ActiveRemoteSource>,
    active_direct: Option<DirectUtf8Source>,
    recent_remote_hashes: RecentHashRing,
    read_job_tx: crossbeam_channel::Sender<ClipReadJob>,
    rt_handle: tokio::runtime::Handle,
    next_local_offer_id: u64,
}

impl WaylandClipState {
    fn ensure_device(&mut self, qh: &QueueHandle<Self>) {
        if self.device.is_none()
            && let (Some(mgr), Some(seat)) = (&self.manager, &self.seat)
        {
            self.device = Some(mgr.get_data_device(seat, qh, ()));
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for WaylandClipState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            if interface == "wl_seat" && state.seat.is_none() {
                state.seat =
                    Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(7), qh, ()));
                state.ensure_device(qh);
            } else if interface == "ext_data_control_manager_v1" && state.manager.is_none() {
                state.manager = Some(registry.bind::<ExtDataControlManagerV1, _, _>(
                    name,
                    version.min(1),
                    qh,
                    (),
                ));
                state.ensure_device(qh);
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for WaylandClipState {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtDataControlManagerV1, ()> for WaylandClipState {
    fn event(
        _: &mut Self,
        _: &ExtDataControlManagerV1,
        _: wayland_protocols::ext::data_control::v1::client::ext_data_control_manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtDataControlOfferV1, ()> for WaylandClipState {
    fn event(
        state: &mut Self,
        offer: &ExtDataControlOfferV1,
        event: ext_data_control_offer_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let ext_data_control_offer_v1::Event::Offer { mime_type } = event {
            let id = wayland_client::Proxy::id(offer).protocol_id();
            state.pending_offers.entry(id).or_default().push(mime_type);
        }
    }
}

const PRISMLINK_OWN_CLIP_MIME: &str = "application/x-prismlink-own-offer";

impl Dispatch<ExtDataControlDeviceV1, ()> for WaylandClipState {
    fn event(
        state: &mut Self,
        _: &ExtDataControlDeviceV1,
        event: ext_data_control_device_v1::Event,
        _: &(),
        conn: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_device_v1::Event::DataOffer { id } => {
                let oid = wayland_client::Proxy::id(&id).protocol_id();
                state.pending_offers.insert(oid, Vec::new());
            }
            ext_data_control_device_v1::Event::Selection { id } => {
                let Some(offer) = id else {
                    return;
                };
                let oid = wayland_client::Proxy::id(&offer).protocol_id();
                let mimes = state.pending_offers.remove(&oid).unwrap_or_default();

                // Suppress self-echo when KWin/Mutter broadcasts our own `set_selection()` back
                // to us, preserving true Lazy Fetch (no eager network download until a local app pastes).
                if mimes.iter().any(|m| m == PRISMLINK_OWN_CLIP_MIME) {
                    offer.destroy();
                    return;
                }

                // Mandatory sensitive clipboard filter (e.g. `x-kde-passwordManagerHint` / KeePassXC):
                // never read, sync, queue, or cache password-manager selections.
                if is_sensitive_clipboard_metadata(&ClipboardOsMetadata {
                    format_names: mimes.clone(),
                    android_is_sensitive: false,
                    windows_can_include_in_history: None,
                }) {
                    debug!("skipping sensitive Linux Wayland clipboard offer");
                    offer.destroy();
                    return;
                }

                // Choose primary MIME type to inspect for SHA-256 anti-loop hash & local cache
                let preferred = pick_preferred_mime(&mimes);
                let Some(mime) = preferred else {
                    offer.destroy();
                    return;
                };

                // Create non-blocking pipe and queue onto the bounded persistent reader thread (M4).
                let mut fds = [-1i32; 2];
                if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0
                {
                    offer.destroy();
                    return;
                }
                let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
                let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };

                offer.receive(mime.clone(), write_fd.as_fd());
                let _ = conn.flush();
                drop(write_fd);
                offer.destroy();

                let offer_id = state.next_local_offer_id;
                state.next_local_offer_id = state.next_local_offer_id.wrapping_add(1).max(1);
                let _ = state.read_job_tx.try_send(ClipReadJob {
                    read_fd,
                    offer_id,
                    mime,
                });
            }
            ext_data_control_device_v1::Event::PrimarySelection { id: Some(offer) } => {
                let oid = wayland_client::Proxy::id(&offer).protocol_id();
                state.pending_offers.remove(&oid);
                offer.destroy();
            }
            ext_data_control_device_v1::Event::Finished => {
                debug!("ext_data_control_device_v1 finished");
                state.device = None;
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(WaylandClipState, ExtDataControlDeviceV1, [
        ext_data_control_device_v1::EVT_DATA_OFFER_OPCODE => (ExtDataControlOfferV1, ()),
    ]);
}

impl Dispatch<ExtDataControlSourceV1, ()> for WaylandClipState {
    fn event(
        state: &mut Self,
        source: &ExtDataControlSourceV1,
        event: ext_data_control_source_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_data_control_source_v1::Event::Send { mime_type, fd } => {
                if mime_type == PRISMLINK_OWN_CLIP_MIME {
                    drop(fd);
                    return;
                }
                // STRICT ANTI-DEADLOCK & ANTI-SIGPIPE DISCIPLINE:
                // Immediately offload pipe write to an independent async task with 5s timeout.
                // NEVER perform blocking I/O or wait on network inside the Wayland dispatch callback!
                if let Some(direct) = &state.active_direct
                    && &direct.source == source
                {
                    let payload = direct.utf8_bytes.clone();
                    state.rt_handle.spawn_blocking(move || {
                        let _ = write_pipe_nonblocking_timeout(fd, &payload, PIPE_IO_TIMEOUT);
                    });
                    return;
                }
                if let Some(active) = &state.active_remote
                    && &active.source == source
                {
                    let offer_id = active.offer_id;
                    let fetcher = active.fetcher.clone();
                    let rt = state.rt_handle.clone();
                    rt.spawn(async move {
                        match tokio::time::timeout(
                            PIPE_IO_TIMEOUT,
                            fetcher.fetch_mime(offer_id, &mime_type),
                        )
                        .await
                        {
                            Ok(Ok(bytes)) => {
                                let _ = tokio::task::spawn_blocking(move || {
                                    let _ =
                                        write_pipe_nonblocking_timeout(fd, &bytes, PIPE_IO_TIMEOUT);
                                })
                                .await;
                            }
                            Ok(Err(e)) => {
                                warn!(offer_id, %mime_type, error = %e, "lazy clipboard fetch failed");
                                drop(fd);
                            }
                            Err(_) => {
                                warn!(offer_id, %mime_type, "lazy clipboard fetch timed out");
                                drop(fd);
                            }
                        }
                    });
                } else {
                    drop(fd);
                }
            }
            ext_data_control_source_v1::Event::Cancelled => {
                if state
                    .active_remote
                    .as_ref()
                    .is_some_and(|a| &a.source == source)
                {
                    if let Some(old) = state.active_remote.take() {
                        old.source.destroy();
                    }
                } else if state
                    .active_direct
                    .as_ref()
                    .is_some_and(|a| &a.source == source)
                {
                    if let Some(old) = state.active_direct.take() {
                        old.source.destroy();
                    }
                } else {
                    source.destroy();
                }
            }
            _ => {}
        }
    }
}

fn pick_preferred_mime(mimes: &[String]) -> Option<String> {
    for want in [
        "text/plain;charset=utf-8",
        "UTF8_STRING",
        "text/plain",
        "image/png",
        "text/html",
    ] {
        if mimes.iter().any(|m| m == want) {
            return Some(want.to_owned());
        }
    }
    mimes
        .iter()
        .find(|m| m.starts_with("text/") || m.starts_with("image/"))
        .cloned()
}

/// Non-blocking poll + write loop immune to `SIGPIPE` / `EPIPE` / stuck reader apps.
fn write_pipe_nonblocking_timeout(
    fd: OwnedFd,
    data: &[u8],
    timeout: Duration,
) -> Result<(), String> {
    let raw = fd.as_raw_fd();
    unsafe {
        let flags = libc::fcntl(raw, libc::F_GETFL);
        if flags >= 0 {
            let _ = libc::fcntl(raw, libc::F_SETFL, flags | libc::O_NONBLOCK);
        }
    }
    let deadline = Instant::now() + timeout;
    let mut written = 0usize;
    while written < data.len() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("clipboard pipe write timed out".into());
        }
        let mut pfd = libc::pollfd {
            fd: raw,
            events: libc::POLLOUT,
            revents: 0,
        };
        let poll_ms = remaining.as_millis().min(200) as libc::c_int;
        let prc = unsafe { libc::poll(&mut pfd, 1, poll_ms) };
        if prc < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(format!("poll(POLLOUT) error: {err}"));
        }
        if prc == 0 {
            continue;
        }
        if (pfd.revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0 {
            return Err("clipboard paste reader closed pipe".into());
        }
        let n = unsafe {
            libc::write(
                raw,
                data[written..].as_ptr().cast::<libc::c_void>(),
                data.len() - written,
            )
        };
        if n > 0 {
            written += n as usize;
        } else if n < 0 {
            let err = std::io::Error::last_os_error();
            match err.raw_os_error() {
                Some(libc::EAGAIN) | Some(libc::EINTR) => continue,
                Some(libc::EPIPE) | Some(libc::ECONNRESET) => {
                    return Err("clipboard reader disconnected (EPIPE)".into());
                }
                _ => return Err(format!("clipboard pipe write failed: {err}")),
            }
        } else {
            break;
        }
    }
    Ok(())
}

fn read_pipe_with_timeout(fd: OwnedFd, timeout: Duration) -> Result<Bytes, String> {
    let raw = fd.as_raw_fd();
    let deadline = Instant::now() + timeout;
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        let mut pfd = libc::pollfd {
            fd: raw,
            events: libc::POLLIN,
            revents: 0,
        };
        let poll_ms = remaining.as_millis().min(100) as libc::c_int;
        let prc = unsafe { libc::poll(&mut pfd, 1, poll_ms) };
        if prc <= 0 {
            continue;
        }
        let n = unsafe { libc::read(raw, chunk.as_mut_ptr().cast(), chunk.len()) };
        if n > 0 {
            let take = (n as usize).min(MAX_LOCAL_CLIPBOARD_BYTES.saturating_sub(out.len()));
            out.extend_from_slice(&chunk[..take]);
            if out.len() >= MAX_LOCAL_CLIPBOARD_BYTES {
                break;
            }
        } else if n == 0 {
            break;
        } else {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EAGAIN) || err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            break;
        }
    }
    Ok(Bytes::from(out))
}

/// Linux Wayland `ext-data-control-v1` delayed-rendering bidirectional clipboard backend.
pub struct WaylandClipboardBackend {
    cmd_tx: Sender<ClipCmd>,
    local_cache: Arc<Mutex<HashMap<String, Bytes>>>,
    local_changes_tx: broadcast::Sender<ClipboardOfferMeta>,
}

impl WaylandClipboardBackend {
    /// Connect to Wayland `ext-data-control-v1` on a dedicated non-blocking background thread.
    /// Returns `Err` gracefully if the compositor does not advertise `ext_data_control_manager_v1`.
    pub fn try_new(rt_handle: tokio::runtime::Handle) -> Result<Self, HostError> {
        // Ensure broken clipboard paste pipes NEVER kill prismlink-host with SIGPIPE!
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        }

        let (cmd_tx, cmd_rx) = crossbeam_channel::bounded::<ClipCmd>(32);
        let (local_changes_tx, _) = broadcast::channel::<ClipboardOfferMeta>(32);
        let local_cache: Arc<Mutex<HashMap<String, Bytes>>> = Arc::new(Mutex::new(HashMap::new()));
        let (init_tx, init_rx) = crossbeam_channel::bounded::<Result<(), String>>(1);

        let cache_bg = local_cache.clone();
        let changes_bg = local_changes_tx.clone();
        thread::Builder::new()
            .name("prismlink-wl-clip".into())
            .spawn(move || {
                run_wayland_clipboard_loop(cmd_rx, cache_bg, changes_bg, rt_handle, init_tx);
            })
            .map_err(HostError::Io)?;

        match init_rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok(())) => {
                info!("Linux Wayland ext-data-control-v1 delayed-rendering clipboard active");
                Ok(Self {
                    cmd_tx,
                    local_cache,
                    local_changes_tx,
                })
            }
            Ok(Err(msg)) => Err(HostError::Clipboard(msg)),
            Err(_) => Err(HostError::Clipboard(
                "Wayland ext-data-control-v1 clipboard init timed out".into(),
            )),
        }
    }

    /// Direct anti-loop UTF-8 text write (used as helper for non-ASCII CJK/Emoji ASR injection).
    pub fn set_direct_utf8_for_paste(&self, text: String) {
        let _ = self.cmd_tx.try_send(ClipCmd::SetDirectUtf8(text));
    }
}

impl Drop for WaylandClipboardBackend {
    fn drop(&mut self) {
        let _ = self.cmd_tx.try_send(ClipCmd::Shutdown);
    }
}

fn run_wayland_clipboard_loop(
    cmd_rx: Receiver<ClipCmd>,
    local_cache: Arc<Mutex<HashMap<String, Bytes>>>,
    local_changes_tx: broadcast::Sender<ClipboardOfferMeta>,
    rt_handle: tokio::runtime::Handle,
    init_tx: Sender<Result<(), String>>,
) {
    let conn = match Connection::connect_to_env() {
        Ok(c) => c,
        Err(e) => {
            let _ = init_tx.send(Err(format!("Wayland connect failed: {e}")));
            return;
        }
    };
    let mut queue = conn.new_event_queue::<WaylandClipState>();
    let qh = queue.handle();
    let _registry = conn.display().get_registry(&qh, ());

    let recent_remote_hashes: RecentHashRing = Arc::new(Mutex::new(VecDeque::with_capacity(16)));
    let (read_job_tx, read_job_rx) = crossbeam_channel::bounded::<ClipReadJob>(4);
    let cache_rd = local_cache;
    let tx_rd = local_changes_tx;
    let recent_rd = recent_remote_hashes.clone();
    let _reader_thread = thread::Builder::new()
        .name("prismlink-wl-clip-rd".into())
        .spawn(move || {
            while let Ok(mut job) = read_job_rx.recv() {
                while let Ok(newer) = read_job_rx.try_recv() {
                    job = newer;
                }
                if let Ok(bytes) = read_pipe_with_timeout(job.read_fd, LOCAL_READ_TIMEOUT)
                    && !bytes.is_empty()
                {
                    let digest = sha256_bytes(&bytes);
                    {
                        let now = Instant::now();
                        let mut recent = recent_rd.lock().unwrap();
                        while recent.front().is_some_and(|(_, t)| {
                            now.saturating_duration_since(*t) > Duration::from_secs(3)
                        }) {
                            recent.pop_front();
                        }
                        if recent.iter().any(|(h, _)| *h == digest) {
                            continue;
                        }
                    }
                    let len = bytes.len() as u64;
                    let mut formats = vec![ClipboardFormatMeta {
                        mime_type: job.mime.clone(),
                        byte_len: len,
                    }];
                    {
                        let mut guard = cache_rd.lock().unwrap();
                        guard.insert(job.mime.clone(), bytes.clone());
                        if job.mime == "text/plain;charset=utf-8" {
                            guard.insert("text/plain".into(), bytes);
                            formats.push(ClipboardFormatMeta {
                                mime_type: "text/plain".into(),
                                byte_len: len,
                            });
                        }
                    }
                    let _ = tx_rd.send(ClipboardOfferMeta {
                        offer_id: job.offer_id,
                        sha256_hash: digest,
                        formats,
                    });
                }
            }
        });

    let mut state = WaylandClipState {
        seat: None,
        manager: None,
        device: None,
        pending_offers: HashMap::new(),
        active_remote: None,
        active_direct: None,
        recent_remote_hashes,
        read_job_tx,
        rt_handle,
        next_local_offer_id: 1,
    };

    if let Err(e) = queue.roundtrip(&mut state) {
        let _ = init_tx.send(Err(format!("Wayland roundtrip failed: {e}")));
        return;
    }
    if state.manager.is_none() || state.device.is_none() {
        let _ = init_tx.send(Err(
            "Wayland compositor does not advertise ext_data_control_manager_v1".into(),
        ));
        return;
    }
    let _ = init_tx.send(Ok(()));

    let wl_fd = conn.as_fd().as_raw_fd();
    loop {
        // 1. Drain outbound Rust commands (advertise remote lazy offer / direct UTF-8 / shutdown)
        loop {
            let cmd = match cmd_rx.try_recv() {
                Ok(cmd) => cmd,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            };
            match cmd {
                ClipCmd::AdvertiseRemote { offer, fetcher } => {
                    if let (Some(mgr), Some(dev)) = (&state.manager, &state.device) {
                        if let Some(old) = state.active_remote.take() {
                            old.source.destroy();
                        }
                        if let Some(old) = state.active_direct.take() {
                            old.source.destroy();
                        }
                        {
                            let mut recent = state.recent_remote_hashes.lock().unwrap();
                            if recent.len() >= 16 {
                                recent.pop_front();
                            }
                            recent.push_back((offer.sha256_hash, Instant::now()));
                        }
                        let src = mgr.create_data_source(&qh, ());
                        src.offer(PRISMLINK_OWN_CLIP_MIME.to_owned());
                        for fmt in &offer.formats {
                            src.offer(fmt.mime_type.clone());
                        }
                        dev.set_selection(Some(&src));
                        state.active_remote = Some(ActiveRemoteSource {
                            source: src,
                            offer_id: offer.offer_id,
                            fetcher,
                        });
                        let _ = conn.flush();
                    }
                }
                ClipCmd::SetDirectUtf8(text) => {
                    if let (Some(mgr), Some(dev)) = (&state.manager, &state.device) {
                        if let Some(old) = state.active_direct.take() {
                            old.source.destroy();
                        }
                        let utf8_bytes = Bytes::from(text.into_bytes());
                        {
                            let mut recent = state.recent_remote_hashes.lock().unwrap();
                            if recent.len() >= 16 {
                                recent.pop_front();
                            }
                            recent.push_back((sha256_bytes(&utf8_bytes), Instant::now()));
                        }
                        let src = mgr.create_data_source(&qh, ());
                        src.offer(PRISMLINK_OWN_CLIP_MIME.to_owned());
                        src.offer("text/plain;charset=utf-8".into());
                        src.offer("UTF8_STRING".into());
                        src.offer("text/plain".into());
                        dev.set_selection(Some(&src));
                        state.active_direct = Some(DirectUtf8Source {
                            source: src,
                            utf8_bytes,
                        });
                        let _ = conn.flush();
                    }
                }
                ClipCmd::Shutdown => return,
            }
        }

        // 2. Non-blocking Wayland event dispatch with 15ms poll
        let _ = queue.dispatch_pending(&mut state);
        let _ = conn.flush();
        if let Some(read_guard) = conn.prepare_read() {
            let mut pfd = libc::pollfd {
                fd: wl_fd,
                events: libc::POLLIN,
                revents: 0,
            };
            let prc = unsafe { libc::poll(&mut pfd, 1, 15) };
            if prc > 0 {
                let _ = read_guard.read();
                if queue.dispatch_pending(&mut state).is_err() {
                    break;
                }
            } else {
                drop(read_guard);
            }
        } else {
            let _ = queue.dispatch_pending(&mut state);
            thread::sleep(Duration::from_millis(5));
        }
    }
}

#[async_trait]
impl ClipboardBackend for WaylandClipboardBackend {
    async fn advertise_remote_offer(
        &self,
        offer: ClipboardOfferMeta,
        fetcher: Arc<dyn ClipboardLazyFetcher>,
    ) -> Result<(), HostError> {
        self.cmd_tx
            .try_send(ClipCmd::AdvertiseRemote { offer, fetcher })
            .map_err(|_| HostError::Clipboard("Wayland clipboard command queue full".into()))
    }

    async fn read_local_mime(&self, mime_type: &str) -> Result<Bytes, HostError> {
        let guard = self.local_cache.lock().unwrap();
        if let Some(bytes) = guard.get(mime_type) {
            return Ok(bytes.clone());
        }
        if mime_type.starts_with("text/plain")
            && let Some(bytes) = guard
                .get("text/plain;charset=utf-8")
                .or_else(|| guard.get("UTF8_STRING"))
                .or_else(|| guard.get("text/plain"))
        {
            return Ok(bytes.clone());
        }
        Err(HostError::Clipboard(format!(
            "MIME '{mime_type}' not present in local Wayland clipboard cache"
        )))
    }

    fn subscribe_local_changes(&self) -> broadcast::Receiver<ClipboardOfferMeta> {
        self.local_changes_tx.subscribe()
    }
}

// Keep WEnum imported cleanly if future protocol versions expand enum matches
const _: fn() = || {
    let _ = std::marker::PhantomData::<WEnum<u32>>;
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nonblocking_pipe_writer_handles_broken_pipe_without_sigpipe_or_deadlock() {
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        }
        let mut fds = [-1i32; 2];
        assert_eq!(
            unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) },
            0
        );
        let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        // Close reader immediately to simulate a pasting app aborting mid-paste -> MUST return Err cleanly, NOT crash!
        drop(read_fd);
        let res = write_pipe_nonblocking_timeout(
            write_fd,
            &vec![0x55u8; 64 * 1024],
            Duration::from_millis(200),
        );
        assert!(res.is_err());
    }
}
