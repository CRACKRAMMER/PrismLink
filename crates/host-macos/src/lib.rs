#[cfg(not(target_os = "macos"))]
use prismlink_host_core::{HostConfig, HostError};

pub mod keymap;

#[cfg(target_os = "macos")]
pub mod audio_sck;
#[cfg(target_os = "macos")]
pub mod clipboard_macos;
#[cfg(target_os = "macos")]
pub mod input_cg;
#[cfg(target_os = "macos")]
pub mod pipeline_sck_vt;
#[cfg(target_os = "macos")]
pub mod privacy_macos;
#[cfg(target_os = "macos")]
pub mod tcc;
#[cfg(target_os = "macos")]
pub mod tray;
#[cfg(target_os = "macos")]
pub mod virtual_display_cg;

#[cfg(target_os = "macos")]
pub mod macos_impl {
    use std::sync::Arc;

    use prismlink_host_core::{
        GamepadInjector, HostConfig, HostError, HostServer, PlatformHealthItem,
        TestPatternPipelineFactory, VideoPipelineFactory,
    };
    use prismlink_media_common::{GamepadHapticsEvent, GamepadKind, GamepadState};
    use prismlink_protocol::proto::PlatformOs;
    use tracing::info;

    use crate::audio_sck::MacOsSckAudioBackend;
    use crate::clipboard_macos::MacOsPasteboardClipboard;
    use crate::input_cg::MacOsInputInjector;
    use crate::pipeline_sck_vt::MacOsVideoPipelineFactory;
    use crate::tcc::collect_tcc_health_checks;
    use crate::virtual_display_cg::MacOsCgVirtualDisplayBackend;

    /// Graceful degradation for virtual gamepads on macOS (requires signed DriverKit entitlement).
    #[derive(Debug, Default)]
    pub struct MacOsUnsupportedGamepadInjector;

    impl GamepadInjector for MacOsUnsupportedGamepadInjector {
        fn is_supported(&self) -> bool {
            false
        }

        fn max_slots(&self) -> u8 {
            0
        }

        fn attach(&self, _slot: u8, _kind: GamepadKind) -> Result<(), HostError> {
            Err(HostError::Unsupported(
                "virtual gamepad injection is not enabled on macOS (DriverKit signing required)"
                    .into(),
            ))
        }

        fn detach(&self, _slot: u8) -> Result<(), HostError> {
            Ok(())
        }

        fn update_state(&self, _slot: u8, _state: &GamepadState) -> Result<(), HostError> {
            Err(HostError::Unsupported(
                "virtual gamepad injection is not enabled on macOS".into(),
            ))
        }

        fn poll_haptics(&self) -> Vec<GamepadHapticsEvent> {
            Vec::new()
        }
    }

    pub fn collect_health_checks() -> Vec<PlatformHealthItem> {
        let mut checks = collect_tcc_health_checks();
        let hal_ready = std::path::Path::new(
            "/Library/Audio/Plug-Ins/HAL/PrismLinkVirtualMic.driver/Contents/MacOS/PrismLinkVirtualMic",
        )
        .is_file();
        checks.push(PlatformHealthItem {
            component: "macos-coreaudio-plugin".into(),
            ok: hal_ready,
            detail: if hal_ready {
                "CoreAudio AudioServerPlugIn virtual mic ready (/Library/Audio/Plug-Ins/HAL/PrismLinkVirtualMic.driver)".into()
            } else {
                "PrismLinkVirtualMic.driver not installed (install HAL plugin for virtual mic or use driverless ASR voice typing)".into()
            },
        });
        checks
    }

    /// Main entry point owning the OS main thread on macOS (required by AppKit / CoreFoundation runloop).
    pub fn run_host(config: HostConfig) -> Result<(), HostError> {
        let checks = collect_health_checks();
        info!(
            host_name = %config.host_name,
            tcp_bind = %config.tcp_bind_addr(),
            udp_bind = %config.udp_bind_addr(),
            "PrismLink macOS Host starting (ScreenCaptureKit + VideoToolbox + CGEventPost)"
        );
        for item in &checks {
            info!(component = %item.component, ok = item.ok, detail = %item.detail, "macOS TCC/health check");
        }

        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("prismlink-host-net")
            .build()
            .map_err(HostError::Io)?;

        let enable_tray = config.enable_tray;
        let host_name = config.host_name.clone();
        let web_enabled = config.enable_webrtc_gateway;
        let running = rt.block_on(async move {
            let video_factory: Arc<dyn VideoPipelineFactory> = if config.test_pattern {
                Arc::new(TestPatternPipelineFactory::default())
            } else {
                Arc::new(MacOsVideoPipelineFactory)
            };
            let input = Arc::new(MacOsInputInjector::default());
            let server = HostServer::new(config, PlatformOs::Macos, video_factory, input)?
                .with_audio(Arc::new(MacOsSckAudioBackend))
                .with_gamepad(Arc::new(MacOsUnsupportedGamepadInjector))
                .with_clipboard(Arc::new(MacOsPasteboardClipboard::new()))
                .with_virtual_display(Arc::new(MacOsCgVirtualDisplayBackend::new()))
                .with_privacy_backend(Arc::new(crate::privacy_macos::MacOsPrivacyGuard::new()))
                .with_health_checks(checks);
            server.start().await
        })?;

        info!(
            host_id = %running.host_id,
            tcp_addr = %running.tcp_addr,
            udp_addr = %running.udp_addr,
            admin_addr = ?running.admin_addr,
            "PrismLink macOS Host ready; press Ctrl+C or choose Quit in menu bar to exit"
        );

        let admin = running.admin_handle();
        let (notif_tx, notif_rx) = std::sync::mpsc::sync_channel::<(String, String)>(4);
        let _ = std::thread::Builder::new()
            .name("prismlink-macos-notify".into())
            .spawn(move || {
                // Single serialized worker calls `.status()` so `/usr/bin/osascript` children are
                // always reaped (zero `<defunct>` zombie leaks) and bursts never flood the OS.
                let esc = |s: &str| {
                    s.replace('\\', "\\\\")
                        .replace('"', "\\\"")
                        .replace(['\r', '\n'], " ")
                };
                while let Ok((title, body)) = notif_rx.recv() {
                    let script = format!(
                        "display notification \"{}\" with title \"{}\"",
                        esc(&body),
                        esc(&title)
                    );
                    let _ = std::process::Command::new("/usr/bin/osascript")
                        .args(["-e", &script])
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .status();
                }
            });
        admin.set_event_notifier(Some(Arc::new(move |ev, ui_lang| {
            let is_zh = if ui_lang.eq_ignore_ascii_case("en") {
                false
            } else if ui_lang.to_ascii_lowercase().starts_with("zh") {
                true
            } else {
                std::env::var("LC_ALL")
                    .or_else(|_| std::env::var("LANG"))
                    .map(|l| l.to_ascii_lowercase().starts_with("zh"))
                    .unwrap_or(false)
            };
            let (title, body): (String, String) = match ev {
                prismlink_host_core::HostEventNotification::ClientConnected {
                    client_name,
                    peer_addr,
                    link_profile,
                } => {
                    if is_zh {
                        (
                            "PrismLink · 设备已连接".to_owned(),
                            format!("{client_name} ({peer_addr} · {link_profile}) 已接入本机"),
                        )
                    } else {
                        (
                            "PrismLink · Device Connected".to_owned(),
                            format!("{client_name} ({peer_addr} · {link_profile}) connected"),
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
                        )
                    } else {
                        (
                            "PrismLink · Device Disconnected".to_owned(),
                            format!("{client_name} disconnected ({reason})"),
                        )
                    }
                }
                prismlink_host_core::HostEventNotification::ChatMessage { sender_name, text } => {
                    let preview: String = text.chars().take(160).collect();
                    if is_zh {
                        (format!("PrismLink · 来自 {sender_name} 的消息"), preview)
                    } else {
                        (format!("PrismLink · Message from {sender_name}"), preview)
                    }
                }
                prismlink_host_core::HostEventNotification::FileReceived {
                    sender_name,
                    file_name,
                    size_bytes,
                } => {
                    if is_zh {
                        (
                            "PrismLink · 已接收文件".to_owned(),
                            format!("{sender_name} 发送了 {file_name} ({size_bytes} B)"),
                        )
                    } else {
                        (
                            "PrismLink · File Received".to_owned(),
                            format!("{sender_name} sent {file_name} ({size_bytes} B)"),
                        )
                    }
                }
            };
            let _ = notif_tx.try_send((title, body));
        })));
        let rt_handle = rt.handle().clone();
        let stop_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let stop_c = stop_flag.clone();
            let admin_c = admin.clone();
            rt.spawn(async move {
                let mut sigterm =
                    tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {
                        admin_c.request_shutdown();
                    }
                    _ = async {
                        if let Some(ref mut s) = sigterm {
                            s.recv().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => {
                        admin_c.request_shutdown();
                    }
                }
                stop_c.store(true, std::sync::atomic::Ordering::Release);
            });
        }

        let stop_c = stop_flag.clone();
        let admin_c = admin.clone();
        rt.spawn(async move {
            admin_c.wait_for_shutdown_request().await;
            stop_c.store(true, std::sync::atomic::Ordering::Release);
        });

        unsafe { crate::clipboard_macos::pl_macos_install_poweroff_observer() };

        if enable_tray && let Ok(mut tray) = crate::tray::MacOsTray::create(&host_name, web_enabled)
        {
            // Drive macOS menu bar tray events & AppKit NSRunLoop directly on the main thread.
            while !stop_flag.load(std::sync::atomic::Ordering::Acquire) {
                if unsafe { crate::clipboard_macos::pl_macos_poweroff_requested() } != 0 {
                    admin.request_shutdown_with_kind(
                        prismlink_host_core::HostShutdownKind::OsPowerOff,
                    );
                    break;
                }
                unsafe { crate::clipboard_macos::pl_macos_pump_runloop_once(0.015) };
                tray.poll_events(&admin, &rt_handle);
            }
        } else {
            // Keep main thread pumping NSRunLoop in headless/no-tray mode so NSPasteboard
            // `dispatch_sync(dispatch_get_main_queue(), ...)` never deadlocks (`H10`).
            while !stop_flag.load(std::sync::atomic::Ordering::Acquire) {
                if unsafe { crate::clipboard_macos::pl_macos_poweroff_requested() } != 0 {
                    admin.request_shutdown_with_kind(
                        prismlink_host_core::HostShutdownKind::OsPowerOff,
                    );
                    break;
                }
                unsafe { crate::clipboard_macos::pl_macos_pump_runloop_once(0.05) };
            }
        }

        // Pump AppKit NSRunLoop while async shutdown runs on the Tokio runtime so any in-flight
        // `NSPasteboard` main-queue dispatch during teardown can NEVER deadlock (Audit #14).
        let shutdown_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let shutdown_done_bg = shutdown_done.clone();
        let shutdown_handle = rt.spawn(async move {
            running.shutdown().await;
            shutdown_done_bg.store(true, std::sync::atomic::Ordering::Release);
        });
        let shutdown_deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !shutdown_done.load(std::sync::atomic::Ordering::Acquire)
            && std::time::Instant::now() < shutdown_deadline
        {
            unsafe { crate::clipboard_macos::pl_macos_pump_runloop_once(0.01) };
        }
        if !shutdown_done.load(std::sync::atomic::Ordering::Acquire) {
            shutdown_handle.abort();
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
pub use macos_impl::{MacOsUnsupportedGamepadInjector, collect_health_checks, run_host};

#[cfg(not(target_os = "macos"))]
pub fn run_host(_config: HostConfig) -> Result<(), HostError> {
    Err(HostError::Unsupported(
        "prismlink-host-macos is only supported on macOS targets".into(),
    ))
}
