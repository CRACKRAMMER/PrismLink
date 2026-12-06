use std::sync::Arc;

use prismlink_host_core::HostError;
use prismlink_media_common::DisplayInfo;
use tracing::{debug, info, warn};
use wayland_client::protocol::wl_registry;
use wayland_client::{Connection, Dispatch, QueueHandle};

use crate::WaylandSessionBackend;
use crate::portal::acquire_portal_session;
use crate::session::AcquiredWaylandSession;

/// Capabilities discovered on a wlroots-family Wayland compositor (Sway, Hyprland, River, Niri, labwc).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WlrootsCapabilities {
    pub has_ext_image_copy_capture: bool,
    pub has_wlr_screencopy: bool,
    pub has_wlr_virtual_pointer: bool,
    pub has_virtual_keyboard: bool,
    pub has_ext_data_control: bool,
    pub has_wlr_data_control: bool,
    pub has_wlr_output_power: bool,
    pub output_count: u32,
}

impl WlrootsCapabilities {
    /// Classify advertised Wayland global interface names into structured P3 wlroots capabilities.
    pub fn classify_globals<'a, I>(interfaces: I) -> Self
    where
        I: IntoIterator<Item = &'a str>,
    {
        let mut caps = Self::default();
        for iface in interfaces {
            match iface {
                "ext_image_copy_capture_manager_v1" => caps.has_ext_image_copy_capture = true,
                "zwlr_screencopy_manager_v1" => caps.has_wlr_screencopy = true,
                "zwlr_virtual_pointer_manager_v1" => caps.has_wlr_virtual_pointer = true,
                "zwp_virtual_keyboard_manager_v1" => caps.has_virtual_keyboard = true,
                "ext_data_control_manager_v1" => caps.has_ext_data_control = true,
                "zwlr_data_control_manager_v1" => caps.has_wlr_data_control = true,
                "zwlr_output_power_manager_v1" => caps.has_wlr_output_power = true,
                "wl_output" => caps.output_count = caps.output_count.saturating_add(1),
                _ => {}
            }
        }
        caps
    }

    pub fn supports_native_capture(&self) -> bool {
        self.has_ext_image_copy_capture || self.has_wlr_screencopy
    }

    pub fn supports_native_input(&self) -> bool {
        self.has_wlr_virtual_pointer && self.has_virtual_keyboard
    }

    pub fn summary(&self) -> String {
        format!(
            "outputs={} ext_copy={} wlr_screencopy={} vptr={} vkbd={} data_ctrl={} output_power={}",
            self.output_count,
            self.has_ext_image_copy_capture,
            self.has_wlr_screencopy,
            self.has_wlr_virtual_pointer,
            self.has_virtual_keyboard,
            self.has_ext_data_control || self.has_wlr_data_control,
            self.has_wlr_output_power
        )
    }
}

struct RegistryProbeState {
    interfaces: Vec<String>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for RegistryProbeState {
    fn event(
        state: &mut Self,
        _proxy: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { interface, .. } = event {
            state.interfaces.push(interface);
        }
    }
}

/// Probe the live Wayland compositor registry for P3 wlroots capture/input/clipboard/DPMS globals.
pub fn probe_wlroots_globals() -> Result<WlrootsCapabilities, HostError> {
    let conn = Connection::connect_to_env()
        .map_err(|e| HostError::Capture(format!("wlroots Wayland connect failed: {e}")))?;
    let display = conn.display();
    let mut queue = conn.new_event_queue::<RegistryProbeState>();
    let qh = queue.handle();
    let mut state = RegistryProbeState {
        interfaces: Vec::new(),
    };
    let _registry = display.get_registry(&qh, ());
    queue
        .roundtrip(&mut state)
        .map_err(|e| HostError::Capture(format!("wlroots Wayland roundtrip failed: {e}")))?;

    let caps = WlrootsCapabilities::classify_globals(state.interfaces.iter().map(String::as_str));
    debug!(summary = %caps.summary(), "Probed wlroots Wayland globals");
    Ok(caps)
}

/// Acquire a P3 wlroots session:
/// 1. Probes the live Wayland registry for `ext-image-copy-capture-v1` / `zwlr_screencopy_manager_v1`
///    and `zwlr_virtual_pointer_v1` / `zwp_virtual_keyboard_v1`.
/// 2. Acquires the PipeWire DMA-BUF + EIS bridge through `xdg-desktop-portal-wlr` / `xdg-desktop-portal-hyprland`
///    while tagging the session as `WaylandSessionBackend::Wlroots` and preserving multi-output metadata.
pub async fn try_acquire_wlroots_native() -> Result<AcquiredWaylandSession, HostError> {
    let caps = tokio::task::spawn_blocking(probe_wlroots_globals)
        .await
        .map_err(|e| HostError::Capture(format!("wlroots probe task failed: {e}")))??;

    if !caps.supports_native_capture() {
        return Err(HostError::Unsupported(format!(
            "compositor does not expose wlroots capture globals ({})",
            caps.summary()
        )));
    }

    info!(
        capabilities = %caps.summary(),
        "P3 wlroots compositor detected; acquiring PipeWire DMA-BUF + EIS session"
    );

    let mut sess = acquire_portal_session().await.map_err(|e| {
        warn!(
            error = %e,
            capabilities = %caps.summary(),
            "wlroots PipeWire/EIS bridge unavailable (ensure xdg-desktop-portal-wlr or xdg-desktop-portal-hyprland is running)"
        );
        e
    })?;
    sess.backend = WaylandSessionBackend::Wlroots;
    if sess.displays.is_empty() {
        sess.displays = vec![DisplayInfo {
            display_id: 0,
            name: "wlroots-Output-1".into(),
            width: sess.width,
            height: sess.height,
            refresh_mhz: 60_000,
            primary: true,
            hdr_capable: false,
            virtual_display: false,
        }];
    }
    let _ = Arc::new(caps);
    Ok(sess)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wlroots_capabilities_classifies_modern_and_legacy_protocols() {
        let caps = WlrootsCapabilities::classify_globals([
            "wl_output",
            "wl_output",
            "ext_image_copy_capture_manager_v1",
            "zwlr_virtual_pointer_manager_v1",
            "zwp_virtual_keyboard_manager_v1",
            "ext_data_control_manager_v1",
            "zwlr_output_power_manager_v1",
        ]);
        assert!(caps.supports_native_capture());
        assert!(caps.supports_native_input());
        assert!(caps.has_ext_data_control);
        assert!(caps.has_wlr_output_power);
        assert_eq!(caps.output_count, 2);

        let minimal = WlrootsCapabilities::classify_globals(["wl_compositor", "wl_shm"]);
        assert!(!minimal.supports_native_capture());
        assert!(!minimal.supports_native_input());
        assert_eq!(minimal.output_count, 0);
    }
}
