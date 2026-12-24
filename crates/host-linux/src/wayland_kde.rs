use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use prismlink_host_core::{
    CreatedVirtualDisplay, HostError, VirtualDisplayBackend, VirtualDisplaySpec,
};
use prismlink_media_common::DisplayInfo;
use tracing::{debug, info, warn};
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols_plasma::screencast::v1::client::{
    zkde_screencast_stream_unstable_v1, zkde_screencast_unstable_v1,
};
use zbus::zvariant::OwnedFd as ZbusOwnedFd;

use crate::WaylandSessionBackend;
use crate::pipeline::LinuxLivePipelineFactory;
use crate::session::AcquiredWaylandSession;

#[derive(Clone)]
struct KdeOutputMeta {
    output: wl_output::WlOutput,
    width: u32,
    height: u32,
    refresh_mhz: u32,
    name: String,
    description: String,
}

struct KdeScreencastState {
    screencast: Option<zkde_screencast_unstable_v1::ZkdeScreencastUnstableV1>,
    outputs: Vec<KdeOutputMeta>,
    stream: Option<zkde_screencast_stream_unstable_v1::ZkdeScreencastStreamUnstableV1>,
    pipewire_node_id: Option<u32>,
    closed_reason: Option<String>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for KdeScreencastState {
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
            if interface == "zkde_screencast_unstable_v1" {
                let bound = registry
                    .bind::<zkde_screencast_unstable_v1::ZkdeScreencastUnstableV1, _, _>(
                        name,
                        version.min(4),
                        qh,
                        (),
                    );
                state.screencast = Some(bound);
            } else if interface == "wl_output" {
                let out = registry.bind::<wl_output::WlOutput, _, _>(name, version.min(4), qh, ());
                state.outputs.push(KdeOutputMeta {
                    output: out,
                    width: 0,
                    height: 0,
                    refresh_mhz: 60_000,
                    name: String::new(),
                    description: String::new(),
                });
            }
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for KdeScreencastState {
    fn event(
        state: &mut Self,
        proxy: &wl_output::WlOutput,
        event: wl_output::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(entry) = state.outputs.iter_mut().find(|o| &o.output == proxy) else {
            return;
        };
        match event {
            wl_output::Event::Mode {
                flags,
                width,
                height,
                refresh,
            } => {
                let is_current = matches!(
                    flags,
                    wayland_client::WEnum::Value(f) if f.contains(wl_output::Mode::Current)
                );
                if is_current {
                    entry.width = width.max(0) as u32;
                    entry.height = height.max(0) as u32;
                    if refresh > 0 {
                        entry.refresh_mhz = refresh as u32;
                    }
                }
            }
            wl_output::Event::Name { name } => {
                entry.name = name;
            }
            wl_output::Event::Description { description } => {
                entry.description = description;
            }
            _ => {}
        }
    }
}

impl Dispatch<zkde_screencast_unstable_v1::ZkdeScreencastUnstableV1, ()> for KdeScreencastState {
    fn event(
        _: &mut Self,
        _: &zkde_screencast_unstable_v1::ZkdeScreencastUnstableV1,
        _: zkde_screencast_unstable_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<zkde_screencast_stream_unstable_v1::ZkdeScreencastStreamUnstableV1, ()>
    for KdeScreencastState
{
    fn event(
        state: &mut Self,
        _: &zkde_screencast_stream_unstable_v1::ZkdeScreencastStreamUnstableV1,
        event: zkde_screencast_stream_unstable_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            zkde_screencast_stream_unstable_v1::Event::Created { node } => {
                debug!(
                    pipewire_node_id = node,
                    "KWin zkde_screencast stream created"
                );
                state.pipewire_node_id = Some(node);
            }
            zkde_screencast_stream_unstable_v1::Event::Closed => {
                state.closed_reason = Some("KWin closed zkde_screencast stream (check /usr/share/applications/com.crackrammer.prismlink.desktop)".into());
            }
            _ => {}
        }
    }
}

struct KdeSessionGuard {
    _conn: Connection,
    _stream: zkde_screencast_stream_unstable_v1::ZkdeScreencastStreamUnstableV1,
    _dbus_conn: zbus::Connection,
    eis_cookie: i32,
}

impl Drop for KdeSessionGuard {
    fn drop(&mut self) {
        self._stream.close();
        let _ = self._conn.flush();
        let conn = self._dbus_conn.clone();
        let cookie = self.eis_cookie;
        // Best-effort async disconnect on runtime if available
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = conn
                    .call_method(
                        Some("org.kde.KWin"),
                        "/org/kde/KWin/EIS/RemoteDesktop",
                        Some("org.kde.KWin.EIS.RemoteDesktop"),
                        "disconnect",
                        &(cookie,),
                    )
                    .await;
            });
        }
    }
}

/// Attempt atomic P1 KDE Plasma 6 native session acquisition:
/// BOTH `zkde_screencast_unstable_v1` AND `org.kde.KWin.EIS.RemoteDesktop::connectToEIS`
/// must succeed; if either is denied (e.g. missing system `.desktop`), clean up completely and
/// return `Err` so the caller atomically falls back to P4 XDG Desktop Portal.
pub async fn try_acquire_kde_native() -> Result<AcquiredWaylandSession, HostError> {
    // Step 1: Connect to Wayland and bind zkde_screencast_unstable_v1 + primary wl_output
    let conn = Connection::connect_to_env()
        .map_err(|e| HostError::Capture(format!("Wayland connect failed: {e}")))?;
    let display = conn.display();
    let mut event_queue = conn.new_event_queue::<KdeScreencastState>();
    let qh = event_queue.handle();

    let mut state = KdeScreencastState {
        screencast: None,
        outputs: Vec::new(),
        stream: None,
        pipewire_node_id: None,
        closed_reason: None,
    };

    let _registry = display.get_registry(&qh, ());
    event_queue
        .roundtrip(&mut state)
        .map_err(|e| HostError::Capture(format!("Wayland initial roundtrip failed: {e}")))?;
    event_queue
        .roundtrip(&mut state)
        .map_err(|e| HostError::Capture(format!("Wayland output mode roundtrip failed: {e}")))?;

    let screencast = state.screencast.as_ref().ok_or_else(|| {
        HostError::PermissionDenied(
            "zkde_screencast_unstable_v1 not advertised by compositor".into(),
        )
    })?;
    let primary = state
        .outputs
        .first()
        .ok_or_else(|| HostError::Capture("no Wayland wl_output found".into()))?
        .clone();
    let width = primary.width;
    let height = primary.height;
    let displays: Vec<DisplayInfo> = state
        .outputs
        .iter()
        .enumerate()
        .map(|(idx, meta)| {
            let label = if !meta.name.is_empty() && !meta.description.is_empty() {
                format!("{} ({})", meta.name, meta.description)
            } else if !meta.name.is_empty() {
                meta.name.clone()
            } else {
                format!("KDE-Output-{}", idx + 1)
            };
            DisplayInfo {
                display_id: idx as u32,
                name: label,
                width: if meta.width > 0 { meta.width } else { 1920 },
                height: if meta.height > 0 { meta.height } else { 1080 },
                refresh_mhz: meta.refresh_mhz.max(30_000),
                primary: idx == 0,
                hdr_capable: false,
                virtual_display: false,
            }
        })
        .collect();

    // Pointer::Embedded (2) embeds cursor cleanly into the screencast buffer
    let stream = screencast.stream_output(
        &primary.output,
        zkde_screencast_unstable_v1::Pointer::Embedded.into(),
        &qh,
        (),
    );
    state.stream = Some(stream.clone());

    // KWin creates the PipeWire screencast node asynchronously (~10-150ms via PipeWire daemon),
    // so pump Wayland events with short waits up to 3s for `Created { node }` or `Closed`.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        event_queue
            .roundtrip(&mut state)
            .map_err(|e| HostError::PermissionDenied(format!("KWin screencast rejected: {e}")))?;
        if state.pipewire_node_id.is_some() || state.closed_reason.is_some() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
    }

    if let Some(reason) = state.closed_reason {
        stream.close();
        let _ = conn.flush();
        return Err(HostError::PermissionDenied(reason));
    }

    let node_id = match state.pipewire_node_id {
        Some(id) => id,
        None => {
            stream.close();
            let _ = conn.flush();
            return Err(HostError::PermissionDenied(
                "KWin did not grant zkde_screencast node_id (install /usr/share/applications/com.crackrammer.prismlink.desktop)".into(),
            ));
        }
    };

    // Step 2: Acquire KWin EIS RemoteDesktop fd atomically (device mask: 1=Pointer | 2=Keyboard = 3)
    let dbus_conn = match zbus::Connection::session().await {
        Ok(c) => c,
        Err(e) => {
            stream.close();
            let _ = conn.flush();
            return Err(HostError::Input(format!(
                "session D-Bus connect failed: {e}"
            )));
        }
    };

    let reply = dbus_conn
        .call_method(
            Some("org.kde.KWin"),
            "/org/kde/KWin/EIS/RemoteDesktop",
            Some("org.kde.KWin.EIS.RemoteDesktop"),
            "connectToEIS",
            &(3i32,),
        )
        .await;

    let (eis_fd, eis_cookie): (OwnedFd, i32) = match reply {
        Ok(msg) => match msg.body().deserialize::<(ZbusOwnedFd, i32)>() {
            Ok((zfd, cookie)) => (OwnedFd::from(zfd), cookie),
            Err(e) => {
                stream.close();
                let _ = conn.flush();
                return Err(HostError::Input(format!(
                    "failed to deserialize KWin connectToEIS reply: {e}"
                )));
            }
        },
        Err(e) => {
            warn!(error = %e, "KWin EIS connectToEIS denied; cleaning up screencast for atomic P4 fallback");
            stream.close();
            let _ = conn.flush();
            return Err(HostError::PermissionDenied(format!(
                "KWin EIS RemoteDesktop denied: {e}"
            )));
        }
    };

    info!(
        pipewire_node_id = node_id,
        width,
        height,
        display_count = displays.len(),
        "Acquired atomic P1 KDE Plasma 6 native screencast + EIS session"
    );

    Ok(AcquiredWaylandSession {
        backend: WaylandSessionBackend::KdePlasma6,
        pipewire_fd: None, // KDE native uses the default user PipeWire daemon
        pipewire_node_id: node_id,
        width: if width > 0 { width } else { 1920 },
        height: if height > 0 { height } else { 1080 },
        displays,
        display_node_opener: Some(Arc::new(open_kde_output_stream_by_index)),
        eis_fd,
        clipboard_session_path: None,
        _guard: Box::new(KdeSessionGuard {
            _conn: conn,
            _stream: stream,
            _dbus_conn: dbus_conn,
            eis_cookie,
        }),
    })
}

struct SingleKdeStreamGuard {
    conn: Connection,
    stream: zkde_screencast_stream_unstable_v1::ZkdeScreencastStreamUnstableV1,
}

impl Drop for SingleKdeStreamGuard {
    fn drop(&mut self) {
        self.stream.close();
        let _ = self.conn.flush();
    }
}

/// Result of opening an on-demand PipeWire screencast stream: `(optional_pw_fd, node_id, lifetime_guard)`.
pub type OpenedDisplayStream = (Option<OwnedFd>, u32, Box<dyn Send>);

/// Open an on-demand KDE `zkde_screencast_unstable_v1` PipeWire stream for the `display_id`-th
/// physical `wl_output` (used for live display switching and concurrent multi-window streaming).
pub fn open_kde_output_stream_by_index(display_id: u32) -> Result<OpenedDisplayStream, HostError> {
    let conn = Connection::connect_to_env()
        .map_err(|e| HostError::Capture(format!("Wayland connect failed: {e}")))?;
    let display = conn.display();
    let mut event_queue = conn.new_event_queue::<KdeScreencastState>();
    let qh = event_queue.handle();

    let mut state = KdeScreencastState {
        screencast: None,
        outputs: Vec::new(),
        stream: None,
        pipewire_node_id: None,
        closed_reason: None,
    };

    let _registry = display.get_registry(&qh, ());
    event_queue
        .roundtrip(&mut state)
        .map_err(|e| HostError::Capture(format!("Wayland output roundtrip failed: {e}")))?;
    event_queue
        .roundtrip(&mut state)
        .map_err(|e| HostError::Capture(format!("Wayland output mode roundtrip failed: {e}")))?;

    let screencast = state.screencast.as_ref().ok_or_else(|| {
        HostError::PermissionDenied("zkde_screencast_unstable_v1 unavailable".into())
    })?;
    let target = state
        .outputs
        .get(display_id as usize)
        .ok_or_else(|| {
            HostError::Capture(format!(
                "KDE wl_output index {display_id} out of range (found {} outputs)",
                state.outputs.len()
            ))
        })?
        .clone();

    let stream = screencast.stream_output(
        &target.output,
        zkde_screencast_unstable_v1::Pointer::Embedded.into(),
        &qh,
        (),
    );
    state.stream = Some(stream.clone());

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        event_queue
            .roundtrip(&mut state)
            .map_err(|e| HostError::PermissionDenied(format!("KWin screencast rejected: {e}")))?;
        if state.pipewire_node_id.is_some() || state.closed_reason.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }

    if let Some(reason) = state.closed_reason {
        stream.close();
        let _ = conn.flush();
        return Err(HostError::PermissionDenied(reason));
    }
    let node_id = state.pipewire_node_id.ok_or_else(|| {
        stream.close();
        let _ = conn.flush();
        HostError::Capture(format!(
            "timed out waiting for KWin screencast node_id on output {display_id}"
        ))
    })?;

    info!(
        display_id,
        output = %target.name,
        pipewire_node_id = node_id,
        "Opened on-demand KDE Plasma 6 wl_output PipeWire stream"
    );

    Ok((
        None,
        node_id,
        Box::new(SingleKdeStreamGuard { conn, stream }),
    ))
}

struct ActiveKdeVirtualOutput {
    conn: Connection,
    stream: zkde_screencast_stream_unstable_v1::ZkdeScreencastStreamUnstableV1,
    _pipewire_node_id: u32,
}

impl Drop for ActiveKdeVirtualOutput {
    fn drop(&mut self) {
        self.stream.close();
        let _ = self.conn.flush();
    }
}

/// Dynamic KDE Plasma 6 virtual display backend powered by `zkde_screencast_unstable_v1`
/// (`stream_virtual_output_with_description` v4, gracefully falling back to `stream_virtual_output` v2).
pub struct KdeVirtualDisplayBackend {
    next_display_id: AtomicU32,
    active: Mutex<HashMap<u32, ActiveKdeVirtualOutput>>,
    supported_verified: AtomicBool,
}

impl KdeVirtualDisplayBackend {
    pub fn new() -> Self {
        Self {
            // Use a disjoint high namespace so virtual displays never collide with physical
            // monitor indices (0, 1, 2, ...).
            next_display_id: AtomicU32::new(10_000),
            active: Mutex::new(HashMap::new()),
            supported_verified: AtomicBool::new(false),
        }
    }
}

impl Default for KdeVirtualDisplayBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl VirtualDisplayBackend for KdeVirtualDisplayBackend {
    fn is_supported(&self) -> bool {
        if self.supported_verified.load(Ordering::Acquire) {
            return true;
        }
        let Ok(conn) = Connection::connect_to_env() else {
            return false;
        };
        let display = conn.display();
        let mut queue = conn.new_event_queue::<KdeScreencastState>();
        let qh = queue.handle();
        let mut state = KdeScreencastState {
            screencast: None,
            outputs: Vec::new(),
            stream: None,
            pipewire_node_id: None,
            closed_reason: None,
        };
        let _reg = display.get_registry(&qh, ());
        if queue.roundtrip(&mut state).is_err() {
            return false;
        }
        let ok = state
            .screencast
            .as_ref()
            .is_some_and(|sc| sc.version() >= 2);
        if ok {
            self.supported_verified.store(true, Ordering::Release);
        }
        ok
    }

    fn create_virtual_display(
        &self,
        spec: VirtualDisplaySpec,
    ) -> Result<CreatedVirtualDisplay, HostError> {
        let conn = Connection::connect_to_env()
            .map_err(|e| HostError::Capture(format!("Wayland connect failed: {e}")))?;
        let display = conn.display();
        let mut event_queue = conn.new_event_queue::<KdeScreencastState>();
        let qh = event_queue.handle();

        let mut state = KdeScreencastState {
            screencast: None,
            outputs: Vec::new(),
            stream: None,
            pipewire_node_id: None,
            closed_reason: None,
        };

        let _registry = display.get_registry(&qh, ());
        event_queue
            .roundtrip(&mut state)
            .map_err(|e| HostError::Capture(format!("Wayland virtual output roundtrip: {e}")))?;

        let screencast = state.screencast.as_ref().ok_or_else(|| {
            HostError::Unsupported(
                "zkde_screencast_unstable_v1 not advertised by compositor".into(),
            )
        })?;
        let ver = screencast.version();
        if ver < 2 {
            return Err(HostError::Unsupported(format!(
                "zkde_screencast_unstable_v1 v{ver} lacks stream_virtual_output (requires v2+)"
            )));
        }

        let display_id = self.next_display_id.fetch_add(1, Ordering::Relaxed);
        let name = format!("PrismLink-VD-{display_id}");
        let desc = format!("PrismLink Virtual Display {}x{}", spec.width, spec.height);
        let pointer_mode: u32 = zkde_screencast_unstable_v1::Pointer::Embedded.into();
        let stream = if ver >= 4 {
            screencast.stream_virtual_output_with_description(
                name.clone(),
                desc,
                spec.width as i32,
                spec.height as i32,
                1.0,
                pointer_mode,
                &qh,
                (),
            )
        } else {
            screencast.stream_virtual_output(
                name.clone(),
                spec.width as i32,
                spec.height as i32,
                1.0,
                pointer_mode,
                &qh,
                (),
            )
        };
        state.stream = Some(stream.clone());

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            event_queue.roundtrip(&mut state).map_err(|e| {
                HostError::PermissionDenied(format!("KWin virtual output rejected: {e}"))
            })?;
            if state.pipewire_node_id.is_some() || state.closed_reason.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }

        if let Some(reason) = state.closed_reason {
            stream.close();
            let _ = conn.flush();
            return Err(HostError::PermissionDenied(reason));
        }

        let node_id = state.pipewire_node_id.ok_or_else(|| {
            stream.close();
            let _ = conn.flush();
            HostError::Capture("timed out waiting for KWin virtual output PipeWire node_id".into())
        })?;

        info!(
            display_id,
            pipewire_node_id = node_id,
            width = spec.width,
            height = spec.height,
            "Created KDE Plasma 6 KWin virtual display"
        );

        self.active.lock().unwrap().insert(
            display_id,
            ActiveKdeVirtualOutput {
                conn,
                stream,
                _pipewire_node_id: node_id,
            },
        );

        let override_factory = Arc::new(LinuxLivePipelineFactory::new(
            None,
            node_id,
            spec.width,
            spec.height,
        ));
        Ok(CreatedVirtualDisplay {
            display: DisplayInfo {
                display_id,
                name,
                width: spec.width,
                height: spec.height,
                refresh_mhz: spec.refresh_mhz,
                hdr_capable: spec.hdr,
                primary: false,
                virtual_display: true,
            },
            override_video_factory: Some(override_factory),
        })
    }

    fn destroy_virtual_display(&self, display_id: u32) -> Result<(), HostError> {
        if let Some(removed) = self.active.lock().unwrap().remove(&display_id) {
            drop(removed);
            info!(display_id, "Destroyed KDE Plasma 6 KWin virtual display");
        }
        Ok(())
    }
}
