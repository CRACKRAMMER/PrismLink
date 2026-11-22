#[cfg(not(target_os = "linux"))]
use prismlink_host_core::{HostConfig, HostError};

#[cfg(target_os = "linux")]
pub mod audio_pw;
#[cfg(target_os = "linux")]
pub mod camera_pw;
#[cfg(target_os = "linux")]
pub mod clipboard_wayland;
#[cfg(target_os = "linux")]
pub mod encoder;
#[cfg(target_os = "linux")]
pub mod gamepad_inputtino;
#[cfg(target_os = "linux")]
pub mod input_eis;
#[cfg(target_os = "linux")]
pub mod pipeline;
#[cfg(target_os = "linux")]
pub mod portal;
#[cfg(target_os = "linux")]
pub mod pw_capture;
#[cfg(target_os = "linux")]
pub mod session;
#[cfg(target_os = "linux")]
pub mod tray;
#[cfg(target_os = "linux")]
pub mod wayland_gnome;
#[cfg(target_os = "linux")]
pub mod wayland_kde;

#[cfg(target_os = "linux")]
pub mod linux_impl {
    use std::path::Path;
    use std::sync::Arc;

    use prismlink_host_core::{
        HostConfig, HostError, HostServer, InputInjector, PlatformHealthItem, VideoPipelineFactory,
    };
    use prismlink_protocol::proto::PlatformOs;
    use tracing::info;

    use crate::audio_pw::PipeWireAudioBackend;
    use crate::camera_pw::PipeWireVirtualCamera;
    use crate::clipboard_wayland::WaylandClipboardBackend;
    use crate::gamepad_inputtino::InputtinoGamepadInjector;
    use crate::input_eis::{EisInputInjector, NoopInputInjector};
    use crate::pipeline::{LinuxLivePipelineFactory, VaapiTestPatternFactory};
    use crate::session::acquire_wayland_session;

    /// Four-tier prompt-free Wayland session backend priority locked by AGENTS.md.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum WaylandSessionBackend {
        /// P1: KDE Plasma 6 (`zkde_screencast_unstable_v1` + `org.kde.KWin.EIS.RemoteDesktop` + `ext-data-control-v1`).
        KdePlasma6,
        /// P2: GNOME Mutter (`org.gnome.Mutter.ScreenCast` RecordArea + `RemoteDesktop` EIS + D-Bus clipboard).
        GnomeMutter,
        /// P3: wlroots compositors (`ext-image-copy-capture-v1` + `zwlr_virtual_pointer_v1` + `ext-data-control-v1`).
        Wlroots,
        /// P4: XDG Desktop Portal fallback (`persist_mode = 2` + atomic `restore_token` rotation).
        XdgPortalFallback,
    }

    impl WaylandSessionBackend {
        pub fn detect_from_env(
            xdg_current_desktop: Option<&str>,
            wayland_display: Option<&str>,
        ) -> Self {
            let _ = wayland_display;
            let desktop = xdg_current_desktop.unwrap_or("").to_ascii_uppercase();
            if desktop.contains("KDE") {
                Self::KdePlasma6
            } else if desktop.contains("GNOME") {
                Self::GnomeMutter
            } else if desktop.contains("SWAY")
                || desktop.contains("HYPRLAND")
                || desktop.contains("RIVER")
                || desktop.contains("WLROOTS")
            {
                Self::Wlroots
            } else {
                Self::XdgPortalFallback
            }
        }
    }

    /// Collect Linux-specific environment health checks (KDE `.desktop`, `/dev/uinput`, render nodes).
    pub fn collect_health_checks(backend: WaylandSessionBackend) -> Vec<PlatformHealthItem> {
        let mut checks = Vec::new();
        checks.push(PlatformHealthItem {
            component: "wayland-backend".into(),
            ok: std::env::var_os("WAYLAND_DISPLAY").is_some(),
            detail: format!("detected desktop route: {backend:?}"),
        });

        if backend == WaylandSessionBackend::KdePlasma6 {
            let desktop_installed =
                Path::new("/usr/share/applications/org.prismlink.Host.desktop").exists();
            checks.push(PlatformHealthItem {
                component: "kde-restricted-desktop-entry".into(),
                ok: desktop_installed,
                detail: if desktop_installed {
                    "system .desktop entry installed (P1 prompt-free KDE active)".into()
                } else {
                    "missing /usr/share/applications/org.prismlink.Host.desktop (will auto-fallback to P4 XDG Portal; see docs/linux-kde-setup.md)".into()
                },
            });
        }

        let render_ok = Path::new("/dev/dri/renderD128").exists();
        checks.push(PlatformHealthItem {
            component: "drm-render-node".into(),
            ok: render_ok,
            detail: if render_ok {
                "/dev/dri/renderD128 ready for zero-copy VA-API DRM_PRIME_2".into()
            } else {
                "no /dev/dri/renderD128 found".into()
            },
        });

        let uinput_exists = Path::new("/dev/uinput").exists();
        let uhid_exists = Path::new("/dev/uhid").exists();
        checks.push(PlatformHealthItem {
            component: "inputtino-gamepad".into(),
            ok: uinput_exists,
            detail: match (uinput_exists, uhid_exists) {
                (true, true) => "/dev/uinput + /dev/uhid ready (multi-gamepad + DualSense 6-axis gyro & haptics)".into(),
                (true, false) => "/dev/uinput ready (Xbox rumble active; grant /dev/uhid rw for DualSense 6-axis gyro)".into(),
                (false, _) => "/dev/uinput missing (load uinput module / add user to input group)".into(),
            },
        });

        checks
    }

    /// Main entry point owning the OS main thread on Linux.
    pub fn run_host(config: HostConfig) -> Result<(), HostError> {
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
        let wayland = std::env::var("WAYLAND_DISPLAY").ok();
        let detected =
            WaylandSessionBackend::detect_from_env(desktop.as_deref(), wayland.as_deref());
        let checks = collect_health_checks(detected);

        info!(
            host_name = %config.host_name,
            tcp_bind = %config.tcp_bind_addr(),
            udp_bind = %config.udp_bind_addr(),
            wayland_mode = ?config.wayland_backend,
            test_pattern = config.test_pattern,
            ?detected,
            "PrismLink Linux Host starting (Phase 2 zero-copy VA-API HDR10/AV1/SW444 + PipeWire Audio + EIS + inputtino)"
        );
        for item in &checks {
            info!(
                component = %item.component,
                ok = item.ok,
                detail = %item.detail,
                "host health check"
            );
        }

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("prismlink-host-net")
            .build()
            .map_err(HostError::Io)?;

        type LinuxSessionDeps = (
            Option<Box<dyn Send>>,
            Arc<dyn VideoPipelineFactory>,
            Arc<dyn InputInjector>,
        );

        rt.block_on(async move {
            let mut checks = checks;
            let clipboard_opt =
                match WaylandClipboardBackend::try_new(tokio::runtime::Handle::current()) {
                    Ok(cb) => {
                        checks.push(PlatformHealthItem {
                            component: "wayland-clipboard".into(),
                            ok: true,
                            detail: "ext-data-control-v1 delayed-rendering clipboard active".into(),
                        });
                        Some(Arc::new(cb))
                    }
                    Err(e) => {
                        checks.push(PlatformHealthItem {
                            component: "wayland-clipboard".into(),
                            ok: false,
                            detail: format!("ext-data-control-v1 unavailable ({e})"),
                        });
                        None
                    }
                };

            let (_session_guard, video_factory, input_injector): LinuxSessionDeps =
                if config.test_pattern {
                    info!("Running in real VA-API hardware --test-pattern mode");
                    (
                        None,
                        Arc::new(VaapiTestPatternFactory::new()),
                        Arc::new(NoopInputInjector),
                    )
                } else {
                    let session = acquire_wayland_session(config.wayland_backend, detected).await?;
                    info!(
                        active_backend = ?session.backend,
                        pipewire_node_id = session.pipewire_node_id,
                        width = session.width,
                        height = session.height,
                        "Wayland screencast + EIS session active"
                    );
                    let mut input = EisInputInjector::from_eis_fd_with_fallback(
                        session.eis_fd,
                        session.width,
                        session.height,
                    )?;
                    if let Some(cb) = &clipboard_opt {
                        input = input.with_clipboard_helper(cb.clone());
                    }
                    let video = Arc::new(LinuxLivePipelineFactory::new(
                        session.pipewire_fd,
                        session.pipewire_node_id,
                        session.width,
                        session.height,
                    ));
                    (Some(session._guard), video, Arc::new(input))
                };

            let gamepad = Arc::new(InputtinoGamepadInjector::new());
            let audio = Arc::new(PipeWireAudioBackend);
            let virtual_camera = Arc::new(PipeWireVirtualCamera::new());
            let enable_tray = config.enable_tray;
            let mut server =
                HostServer::new(config, PlatformOs::Linux, video_factory, input_injector)?
                    .with_audio(audio)
                    .with_gamepad(gamepad)
                    .with_virtual_camera(virtual_camera)
                    .with_health_checks(checks);
            if detected == WaylandSessionBackend::KdePlasma6 {
                server = server.with_virtual_display(Arc::new(
                    crate::wayland_kde::KdeVirtualDisplayBackend::new(),
                ));
            }
            if let Some(cb) = clipboard_opt {
                server = server.with_clipboard(cb);
            }
            let running = server.start().await?;
            let tray_guard = if enable_tray {
                crate::tray::spawn_linux_tray_if_graphical(running.admin_handle()).await
            } else {
                None
            };
            info!(
                host_id = %running.host_id,
                tcp_addr = %running.tcp_addr,
                udp_addr = %running.udp_addr,
                admin_addr = ?running.admin_addr,
                web_addr = ?running.web_addr,
                "PrismLink Linux Host ready; press Ctrl+C or choose Quit in system tray to exit"
            );

            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = running.wait_for_shutdown_request() => {}
            }
            info!("Shutting down PrismLink Linux Host...");
            if let Some(tg) = tray_guard {
                tg.stop();
            }
            running.shutdown().await;
            Ok(())
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn detects_four_tier_wayland_backend_route() {
            assert_eq!(
                WaylandSessionBackend::detect_from_env(Some("KDE"), Some("wayland-1")),
                WaylandSessionBackend::KdePlasma6
            );
            assert_eq!(
                WaylandSessionBackend::detect_from_env(Some("ubuntu:GNOME"), Some("wayland-0")),
                WaylandSessionBackend::GnomeMutter
            );
            assert_eq!(
                WaylandSessionBackend::detect_from_env(Some("Hyprland"), Some("wayland-1")),
                WaylandSessionBackend::Wlroots
            );
            assert_eq!(
                WaylandSessionBackend::detect_from_env(Some("COSMIC"), Some("wayland-1")),
                WaylandSessionBackend::XdgPortalFallback
            );
        }
    }
}

#[cfg(target_os = "linux")]
pub use linux_impl::{WaylandSessionBackend, collect_health_checks, run_host};

#[cfg(not(target_os = "linux"))]
pub fn run_host(_config: HostConfig) -> Result<(), HostError> {
    Err(HostError::Unsupported(
        "prismlink-host-linux is only supported on Linux targets".into(),
    ))
}
