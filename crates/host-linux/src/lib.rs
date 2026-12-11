#[cfg(not(target_os = "linux"))]
use prismlink_host_core::{HostConfig, HostError};

#[cfg(target_os = "linux")]
pub mod audio_pw;
#[cfg(target_os = "linux")]
pub mod camera_pw;
#[cfg(target_os = "linux")]
pub mod clipboard_dbus;
#[cfg(target_os = "linux")]
pub mod clipboard_wayland;
#[cfg(target_os = "linux")]
pub mod drm_kms_capture;
#[cfg(target_os = "linux")]
pub mod encoder;
#[cfg(target_os = "linux")]
pub mod gamepad_inputtino;
#[cfg(target_os = "linux")]
pub mod input_eis;
#[cfg(target_os = "linux")]
pub mod input_uinput_kbm;
#[cfg(target_os = "linux")]
pub mod logind_handover;
#[cfg(target_os = "linux")]
pub mod pipeline;
#[cfg(target_os = "linux")]
pub mod portal;
#[cfg(target_os = "linux")]
pub mod privacy;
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
pub mod wayland_wlroots;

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

    /// Four-tier prompt-free Wayland session backend priority.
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
                Path::new("/usr/share/applications/com.crackrammer.prismlink.desktop").exists()
                    || Path::new("/usr/share/applications/org.prismlink.PrismLink.desktop")
                        .exists()
                    || Path::new("/usr/share/applications/org.prismlink.Host.desktop").exists();
            checks.push(PlatformHealthItem {
                component: "kde-restricted-desktop-entry".into(),
                ok: desktop_installed,
                detail: if desktop_installed {
                    "system .desktop entry installed (P1 prompt-free KDE active)".into()
                } else {
                    "missing /usr/share/applications/com.crackrammer.prismlink.desktop (will auto-fallback to P4 XDG Portal; see docs/linux-kde-setup.md)".into()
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

        checks.push(crate::logind_handover::check_polkit_unlock_rule_health());

        checks
    }

    /// System-level SDDM greeter supervisor (`prismlink-host --system-greeter`, Scheme A).
    ///
    /// Serves DRM/KMS DMA-BUF frames + `/dev/uinput` keyboard/mouse while `seat0` is in a display
    /// manager greeter session, then immediately shuts down and releases TCP/UDP ports upon user
    /// login so the user's graphical `prismlink-host` daemon takes over seamlessly.
    async fn run_system_greeter_supervisor(config: HostConfig) -> Result<(), HostError> {
        use std::time::Duration;
        use tracing::warn;

        use crate::drm_kms_capture::DrmKmsPipelineFactory;
        use crate::input_uinput_kbm::UinputKbmInjector;
        use crate::logind_handover::{
            GreeterHandoverAction, SeatGraphicsState, decide_greeter_action,
            query_seat0_graphics_state,
        };

        info!(
            host_name = %config.host_name,
            data_dir = %config.data_dir.display(),
            tcp_bind = %config.tcp_bind_addr(),
            udp_bind = %config.udp_bind_addr(),
            "PrismLink Linux System Greeter supervisor starting (DRM/KMS + /dev/uinput + logind handover)"
        );

        let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .map_err(HostError::Io)?;
        let mut active_server: Option<prismlink_host_core::RunningHostServer> = None;
        let mut poll = tokio::time::interval(Duration::from_millis(1200));
        poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            let seat_state = if config.test_pattern {
                SeatGraphicsState::Greeter {
                    session_id: "test-greeter".into(),
                }
            } else {
                match query_seat0_graphics_state().await {
                    Ok(st) => st,
                    Err(e) => {
                        warn!(error = %e, "logind seat0 query failed; retrying");
                        SeatGraphicsState::None
                    }
                }
            };

            match decide_greeter_action(active_server.is_some(), &seat_state) {
                GreeterHandoverAction::StartServing => {
                    info!(
                        ?seat_state,
                        "SDDM greeter active on seat0 — starting DRM/KMS host"
                    );
                    let video_factory: Arc<dyn VideoPipelineFactory> = if config.test_pattern {
                        Arc::new(VaapiTestPatternFactory::new())
                    } else {
                        Arc::new(DrmKmsPipelineFactory::new(None))
                    };
                    let input_injector: Arc<dyn InputInjector> = match UinputKbmInjector::new() {
                        Ok(inj) => Arc::new(inj),
                        Err(e) => {
                            warn!(error = %e, "Failed to open /dev/uinput in greeter mode; input disabled");
                            Arc::new(NoopInputInjector)
                        }
                    };
                    let greeter_checks = vec![
                        PlatformHealthItem {
                            component: "drm-kms-greeter".into(),
                            ok: true,
                            detail: "System greeter DRM/KMS + /dev/uinput active".into(),
                        },
                        crate::logind_handover::check_polkit_unlock_rule_health(),
                    ];
                    match HostServer::new(
                        config.clone(),
                        PlatformOs::Linux,
                        video_factory,
                        input_injector,
                    ) {
                        Ok(srv) => match srv.with_health_checks(greeter_checks).start().await {
                            Ok(running) => {
                                if config.issue_pin_on_start {
                                    let pin = running.issue_pin();
                                    // Never emit plaintext pairing PINs to system journald (Audit #3).
                                    // Write the active greeter PIN strictly to a 0600 file in `data_dir`.
                                    let pin_path = config.data_dir.join("greeter_pin.txt");
                                    if let Some(parent) = pin_path.parent() {
                                        let _ = std::fs::create_dir_all(parent);
                                    }
                                    {
                                        use std::io::Write;
                                        use std::os::unix::fs::OpenOptionsExt;
                                        let _ = std::fs::remove_file(&pin_path);
                                        if let Ok(mut f) = std::fs::OpenOptions::new()
                                            .create_new(true)
                                            .write(true)
                                            .mode(0o600)
                                            .open(&pin_path)
                                        {
                                            let _ = writeln!(f, "{}", pin.pin);
                                        }
                                    }
                                    info!(
                                        ttl_secs = pin.expires_at.saturating_duration_since(std::time::Instant::now()).as_secs(),
                                        pin_file = %pin_path.display(),
                                        "System greeter startup PIN issued (written to 0600 runtime file; redacted from journald)"
                                    );
                                }
                                info!(
                                    host_id = %running.host_id,
                                    tcp_addr = %running.tcp_addr,
                                    udp_addr = %running.udp_addr,
                                    "PrismLink System Greeter Host listening for pre-login connection"
                                );
                                active_server = Some(running);
                            }
                            Err(e) => {
                                warn!(
                                    error = %e,
                                    "System greeter HostServer bind failed (user daemon may still hold ports); will retry"
                                );
                            }
                        },
                        Err(e) => {
                            warn!(error = %e, "Failed to construct system greeter HostServer");
                        }
                    }
                }
                GreeterHandoverAction::StopAndHandover => {
                    info!(
                        ?seat_state,
                        "User graphical session active on seat0 — handing over TCP/UDP ports to user prismlink-host"
                    );
                    if let Some(running) = active_server.take() {
                        running.shutdown().await;
                    }
                }
                GreeterHandoverAction::KeepCurrent => {}
            }

            tokio::select! {
                _ = poll.tick() => {}
                _ = tokio::signal::ctrl_c() => {
                    info!("System greeter received SIGINT; shutting down");
                    break;
                }
                _ = sigterm.recv() => {
                    info!("System greeter received SIGTERM; shutting down");
                    break;
                }
            }
        }

        if let Some(running) = active_server.take() {
            running.shutdown().await;
        }
        Ok(())
    }

    /// Main entry point owning the OS main thread on Linux.
    pub fn run_host(config: HostConfig) -> Result<(), HostError> {
        if config.system_greeter {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .thread_name("prismlink-greeter")
                .build()
                .map_err(HostError::Io)?;
            return rt.block_on(run_system_greeter_supervisor(config));
        }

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
            let mut wayland_cb_for_eis: Option<Arc<WaylandClipboardBackend>> = None;
            let mut ext_data_control_err: Option<String> = None;
            let mut clipboard_opt: Option<Arc<dyn prismlink_host_core::ClipboardBackend>> =
                match WaylandClipboardBackend::try_new(tokio::runtime::Handle::current()) {
                    Ok(cb) => {
                        checks.push(PlatformHealthItem {
                            component: "wayland-clipboard".into(),
                            ok: true,
                            detail: "ext-data-control-v1 delayed-rendering clipboard active".into(),
                        });
                        let arc = Arc::new(cb);
                        wayland_cb_for_eis = Some(arc.clone());
                        Some(arc)
                    }
                    Err(e) => {
                        ext_data_control_err = Some(e.to_string());
                        None
                    }
                };

            let mut clipboard_session_hint: Option<(
                WaylandSessionBackend,
                Option<zbus::zvariant::OwnedObjectPath>,
            )> = None;

            let mut eis_for_late_clipboard: Option<Arc<EisInputInjector>> = None;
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
                    clipboard_session_hint = Some((
                        session.backend,
                        session.clipboard_session_path.clone(),
                    ));
                    let mut input = EisInputInjector::from_eis_fd_with_fallback(
                        session.eis_fd,
                        session.width,
                        session.height,
                    )?;
                    if let Some(cb) = &wayland_cb_for_eis {
                        input = input.with_clipboard_helper(cb.clone());
                    }
                    let input_arc = Arc::new(input);
                    eis_for_late_clipboard = Some(input_arc.clone());
                    let video = Arc::new(
                        LinuxLivePipelineFactory::new(
                            session.pipewire_fd,
                            session.pipewire_node_id,
                            session.width,
                            session.height,
                        )
                        .with_displays(session.displays, session.display_node_opener),
                    );
                    (Some(session._guard), video, input_arc)
                };

            if clipboard_opt.is_none() {
                let dbus_mode = match clipboard_session_hint {
                    Some((WaylandSessionBackend::GnomeMutter, Some(session_path))) => {
                        crate::clipboard_dbus::DbusClipboardMode::GnomeMutter { session_path }
                    }
                    Some((
                        WaylandSessionBackend::XdgPortalFallback | WaylandSessionBackend::Wlroots,
                        Some(session_path),
                    )) => crate::clipboard_dbus::DbusClipboardMode::XdgPortal { session_path },
                    _ => crate::clipboard_dbus::DbusClipboardMode::CommandLineFallback,
                };
                match crate::clipboard_dbus::DbusSessionClipboardBackend::connect(dbus_mode).await {
                    Ok(dbus_cb) => {
                        let ext_err = ext_data_control_err.as_deref().unwrap_or("unavailable");
                        checks.push(PlatformHealthItem {
                            component: "wayland-clipboard".into(),
                            ok: true,
                            detail: format!(
                                "D-Bus / fallback clipboard bridge active (ext-data-control-v1 unavailable: {ext_err})"
                            ),
                        });
                        let dbus_arc = Arc::new(dbus_cb);
                        if let Some(eis) = &eis_for_late_clipboard {
                            eis.set_clipboard_helper(dbus_arc.clone());
                        }
                        clipboard_opt = Some(dbus_arc);
                    }
                    Err(dbus_err) => {
                        let ext_err = ext_data_control_err.as_deref().unwrap_or("unavailable");
                        checks.push(PlatformHealthItem {
                            component: "wayland-clipboard".into(),
                            ok: false,
                            detail: format!(
                                "ext-data-control-v1 unavailable ({ext_err}); D-Bus fallback failed: {dbus_err}"
                            ),
                        });
                    }
                }
            }

            let gamepad = Arc::new(InputtinoGamepadInjector::new());
            let audio = Arc::new(PipeWireAudioBackend);
            let virtual_camera = Arc::new(PipeWireVirtualCamera::new());
            let privacy_guard = Arc::new(crate::privacy::LinuxPrivacyGuard::new());
            let session_unlocker = Arc::new(crate::logind_handover::SystemdLogindUnlocker::new());
            let enable_tray = config.enable_tray;
            let mut server =
                HostServer::new(config, PlatformOs::Linux, video_factory, input_injector)?
                    .with_audio(audio)
                    .with_gamepad(gamepad)
                    .with_virtual_camera(virtual_camera)
                    .with_privacy_backend(privacy_guard)
                    .with_session_unlocker(session_unlocker)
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
            // Install interactive Linux desktop notification (Allow / View-Only / Deny action buttons)
            // for incoming session approval requests.
            {
                let admin_for_notif = running.admin_handle();
                let rt_handle = tokio::runtime::Handle::current();
                let admin_cb = admin_for_notif.clone();
                admin_for_notif.set_approval_notifier(Some(Arc::new(move |req| {
                    let req_id = req.request_id.clone();
                    let title = "PrismLink 连接审批请求".to_owned();
                    let body = format!(
                        "{} ({}) 请求连接本机（30s 超时）",
                        req.client_name, req.peer_addr
                    );
                    let admin_inner = admin_cb.clone();
                    rt_handle.spawn(async move {
                        use futures_util::StreamExt;
                        let Ok(conn) = zbus::Connection::session().await else {
                            return;
                        };
                        let hints: std::collections::HashMap<&str, zbus::zvariant::Value<'_>> =
                            std::collections::HashMap::new();
                        let actions: Vec<&str> = vec![
                            "allow",
                            "允许控制",
                            "view_only",
                            "仅观看",
                            "deny",
                            "拒绝",
                        ];
                        let Ok(reply) = conn
                            .call_method(
                                Some("org.freedesktop.Notifications"),
                                "/org/freedesktop/Notifications",
                                Some("org.freedesktop.Notifications"),
                                "Notify",
                                &(
                                    "PrismLink",
                                    0u32,
                                    "com.crackrammer.prismlink",
                                    title.as_str(),
                                    body.as_str(),
                                    actions,
                                    hints,
                                    30_000i32,
                                ),
                            )
                            .await
                        else {
                            return;
                        };
                        let Ok(notif_id) = reply.body().deserialize::<u32>() else {
                            return;
                        };
                        let Ok(rule) = zbus::MatchRule::builder()
                            .msg_type(zbus::message::Type::Signal)
                            .interface("org.freedesktop.Notifications")
                            .and_then(|b| b.member("ActionInvoked"))
                            .map(|b| b.build())
                        else {
                            return;
                        };
                        let Ok(mut stream) =
                            zbus::MessageStream::for_match_rule(rule, &conn, Some(16)).await
                        else {
                            return;
                        };
                        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(31);
                        while let Ok(Some(Ok(msg))) =
                            tokio::time::timeout_at(deadline, stream.next()).await
                        {
                            if let Ok((id, action_key)) = msg.body().deserialize::<(u32, String)>()
                                && id == notif_id
                            {
                                let decision = match action_key.as_str() {
                                    "allow" => prismlink_host_core::ApprovalDecision::Accept(
                                        prismlink_host_core::SessionPermissions::default(),
                                    ),
                                    "view_only" => prismlink_host_core::ApprovalDecision::Accept(
                                        prismlink_host_core::SessionPermissions::view_only_preset(),
                                    ),
                                    _ => prismlink_host_core::ApprovalDecision::Reject(
                                        "denied via desktop notification".to_owned(),
                                    ),
                                };
                                admin_inner.decide_pending_approval(&req_id, decision);
                                break;
                            }
                        }
                    });
                })));

                // Install Linux D-Bus desktop notifications for connect/disconnect/chat/file events.
                let rt_events = tokio::runtime::Handle::current();
                admin_for_notif.set_event_notifier(Some(Arc::new(move |ev, ui_lang| {
                    let is_zh = if ui_lang.eq_ignore_ascii_case("en") {
                        false
                    } else if ui_lang.to_ascii_lowercase().starts_with("zh") {
                        true
                    } else {
                        std::env::var("LANG")
                            .map(|l| l.to_ascii_lowercase().starts_with("zh"))
                            .unwrap_or(false)
                    };
                    let (title, body, with_open_action): (String, String, bool) = match ev {
                        prismlink_host_core::HostEventNotification::ClientConnected {
                            client_name,
                            peer_addr,
                            link_profile,
                        } => {
                            if is_zh {
                                (
                                    "PrismLink · 设备已连接".to_owned(),
                                    format!("{client_name} ({peer_addr} · {link_profile}) 已接入本机"),
                                    false,
                                )
                            } else {
                                (
                                    "PrismLink · Device Connected".to_owned(),
                                    format!("{client_name} ({peer_addr} · {link_profile}) connected"),
                                    false,
                                )
                            }
                        }
                        prismlink_host_core::HostEventNotification::ClientDisconnected {
                            client_name,
                            reason,
                        } => {
                            if is_zh {
                                (
                                    "PrismLink · 设备已断开".to_owned(),
                                    format!("{client_name} 已断开连接 ({reason})"),
                                    false,
                                )
                            } else {
                                (
                                    "PrismLink · Device Disconnected".to_owned(),
                                    format!("{client_name} disconnected ({reason})"),
                                    false,
                                )
                            }
                        }
                        prismlink_host_core::HostEventNotification::ChatMessage {
                            sender_name,
                            text,
                        } => {
                            let preview: String = text.chars().take(160).collect();
                            if is_zh {
                                (
                                    format!("PrismLink · 来自 {sender_name} 的消息"),
                                    preview,
                                    true,
                                )
                            } else {
                                (
                                    format!("PrismLink · Message from {sender_name}"),
                                    preview,
                                    true,
                                )
                            }
                        }
                        prismlink_host_core::HostEventNotification::FileReceived {
                            sender_name,
                            file_name,
                            size_bytes,
                        } => {
                            let human = if *size_bytes >= 1024 * 1024 {
                                format!("{:.1} MB", *size_bytes as f64 / (1024.0 * 1024.0))
                            } else if *size_bytes >= 1024 {
                                format!("{:.1} KB", *size_bytes as f64 / 1024.0)
                            } else {
                                format!("{size_bytes} B")
                            };
                            if is_zh {
                                (
                                    "PrismLink · 已接收文件".to_owned(),
                                    format!("{sender_name} 发送了 {file_name} ({human})"),
                                    false,
                                )
                            } else {
                                (
                                    "PrismLink · File Received".to_owned(),
                                    format!("{sender_name} sent {file_name} ({human})"),
                                    false,
                                )
                            }
                        }
                    };
                    let open_label = if is_zh {
                        "打开 PrismLink"
                    } else {
                        "Open PrismLink"
                    };
                    rt_events.spawn(async move {
                        use futures_util::StreamExt;
                        let Ok(conn) = zbus::Connection::session().await else {
                            return;
                        };
                        let hints: std::collections::HashMap<&str, zbus::zvariant::Value<'_>> =
                            std::collections::HashMap::new();
                        let actions: Vec<&str> = if with_open_action {
                            vec!["default", open_label]
                        } else {
                            Vec::new()
                        };
                        let Ok(reply) = conn
                            .call_method(
                                Some("org.freedesktop.Notifications"),
                                "/org/freedesktop/Notifications",
                                Some("org.freedesktop.Notifications"),
                                "Notify",
                                &(
                                    "PrismLink",
                                    0u32,
                                    "com.crackrammer.prismlink",
                                    title.as_str(),
                                    body.as_str(),
                                    actions,
                                    hints,
                                    6_000i32,
                                ),
                            )
                            .await
                        else {
                            return;
                        };
                        if !with_open_action {
                            return;
                        }
                        let Ok(notif_id) = reply.body().deserialize::<u32>() else {
                            return;
                        };
                        let Ok(rule) = zbus::MatchRule::builder()
                            .msg_type(zbus::message::Type::Signal)
                            .interface("org.freedesktop.Notifications")
                            .and_then(|b| b.member("ActionInvoked"))
                            .map(|b| b.build())
                        else {
                            return;
                        };
                        let Ok(mut stream) =
                            zbus::MessageStream::for_match_rule(rule, &conn, Some(8)).await
                        else {
                            return;
                        };
                        let deadline =
                            tokio::time::Instant::now() + std::time::Duration::from_secs(15);
                        while let Ok(Some(Ok(msg))) =
                            tokio::time::timeout_at(deadline, stream.next()).await
                        {
                            if let Ok((id, _action)) = msg.body().deserialize::<(u32, String)>()
                                && id == notif_id
                            {
                                if let Ok(exe) = std::env::current_exe()
                                    && exe
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .is_some_and(|n| n == "prismlink")
                                {
                                    let _ = std::process::Command::new(exe)
                                        .stdin(std::process::Stdio::null())
                                        .stdout(std::process::Stdio::null())
                                        .stderr(std::process::Stdio::null())
                                        .spawn();
                                }
                                break;
                            }
                        }
                    });
                })));
            }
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

            let admin_logind = running.admin_handle();
            tokio::spawn(async move {
                use futures_util::StreamExt;
                let Ok(conn) = zbus::Connection::system().await else {
                    return;
                };
                let Ok(rule) = zbus::MatchRule::builder()
                    .msg_type(zbus::message::Type::Signal)
                    .interface("org.freedesktop.login1.Manager")
                    .and_then(|b| b.member("PrepareForShutdown"))
                    .map(|b| b.build())
                else {
                    return;
                };
                let Ok(mut stream) =
                    zbus::MessageStream::for_match_rule(rule, &conn, Some(4)).await
                else {
                    return;
                };
                while let Some(Ok(msg)) = stream.next().await {
                    if let Ok(starting_shutdown) = msg.body().deserialize::<bool>()
                        && starting_shutdown
                    {
                        info!("Received systemd-logind PrepareForShutdown(true); broadcasting graceful host shutdown");
                        admin_logind
                            .request_shutdown_with_kind(prismlink_host_core::HostShutdownKind::OsPowerOff);
                        break;
                    }
                }
            });

            let mut sigterm =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();

            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    running.admin_handle().request_shutdown();
                }
                _ = async {
                    if let Some(ref mut s) = sigterm {
                        s.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    info!("Received SIGTERM; shutting down PrismLink Linux Host gracefully");
                    running.admin_handle().request_shutdown();
                }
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
