#[cfg(not(target_os = "windows"))]
use prismlink_host_core::{HostConfig, HostError};

pub mod keymap;

#[cfg(any(target_os = "windows", test))]
mod virtual_mic;

#[cfg(target_os = "windows")]
pub mod audio_wasapi;
#[cfg(target_os = "windows")]
pub mod capture_dxgi;
#[cfg(target_os = "windows")]
pub mod clipboard_win32;
#[cfg(target_os = "windows")]
pub mod encoder_mf;
#[cfg(target_os = "windows")]
pub mod gamepad_vigem;
#[cfg(target_os = "windows")]
pub mod input_win32;
#[cfg(target_os = "windows")]
pub mod privacy_win32;
#[cfg(target_os = "windows")]
pub mod service_scm;
#[cfg(target_os = "windows")]
pub mod tray;
#[cfg(target_os = "windows")]
pub mod virtual_display_idd;

#[cfg(target_os = "windows")]
pub mod windows_impl {
    use std::sync::Arc;

    use prismlink_host_core::{
        HostConfig, HostError, HostServer, PlatformHealthItem, TestPatternPipelineFactory,
        VideoPipelineFactory,
    };
    use prismlink_protocol::proto::PlatformOs;
    use tracing::info;

    use crate::audio_wasapi::WindowsWasapiAudioBackend;
    use crate::clipboard_win32::Win32DelayedClipboard;
    use crate::encoder_mf::WindowsVideoPipelineFactory;
    use crate::gamepad_vigem::WindowsVigemGamepadInjector;
    use crate::input_win32::WindowsInputInjector;
    use crate::virtual_display_idd::WindowsIddVirtualDisplayBackend;

    /// Windows capture backend priority:
    /// DXGI Desktop Duplication (primary) -> Windows.Graphics.Capture (fallback).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum WindowsCaptureRoute {
        DxgiDesktopDuplication,
        WindowsGraphicsCapture,
    }

    pub fn collect_health_checks() -> Vec<PlatformHealthItem> {
        vec![
            PlatformHealthItem {
                component: "windows-capture".into(),
                ok: true,
                detail: "DXGI Desktop Duplication primary + WGC fallback ready".into(),
            },
            PlatformHealthItem {
                component: "windows-input".into(),
                ok: true,
                detail: "Win32 SendInput raw relative mouse + PS/2 Set-1 scancodes ready".into(),
            },
            PlatformHealthItem {
                component: "windows-service-ipc".into(),
                ok: true,
                detail: "UAC / lockscreen desktop service IPC boundary reserved".into(),
            },
        ]
    }

    /// Main entry point owning the OS main thread on Windows.
    pub fn run_host(config: HostConfig) -> Result<(), HostError> {
        info!(
            host_name = %config.host_name,
            tcp_bind = %config.tcp_bind_addr(),
            udp_bind = %config.udp_bind_addr(),
            "PrismLink Windows Host starting (DXGI + SendInput)"
        );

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
                Arc::new(WindowsVideoPipelineFactory)
            };
            let input = Arc::new(WindowsInputInjector::default());
            let audio = Arc::new(WindowsWasapiAudioBackend);
            let gamepad = Arc::new(WindowsVigemGamepadInjector::new());
            let virtual_display = Arc::new(WindowsIddVirtualDisplayBackend::new());
            let privacy = Arc::new(crate::privacy_win32::WindowsPrivacyGuard::new());
            let server =
                HostServer::new_managed(config, PlatformOs::Windows, video_factory, input)?
                    .with_audio(audio)
                    .with_gamepad(gamepad)
                    .with_lazy_clipboard_fallback(Arc::new(|| {
                        Arc::new(Win32DelayedClipboard::new())
                    }))
                    .with_daemon_clipboard_bridge(true)
                    .with_virtual_display(virtual_display)
                    .with_privacy_backend(privacy)
                    .with_health_checks(collect_health_checks());
            server.start().await
        })?;

        info!(
            host_id = %running.host_id,
            tcp_addr = %running.tcp_addr,
            udp_addr = %running.udp_addr,
            admin_addr = ?running.admin_addr,
            "PrismLink Windows Host ready; press Ctrl+C or choose Quit in system tray to exit"
        );

        let admin = running.admin_handle();
        let (notif_tx, notif_rx) = std::sync::mpsc::sync_channel::<(String, String)>(2);
        let _ = std::thread::Builder::new()
            .name("prismlink-win-notify".into())
            .spawn(move || {
                // Single serialized worker ensures at most one PowerShell balloon runs at a time
                // and every child is reaped via `.status()` (prevents process storms on bursts).
                let ps = r#"Add-Type -AssemblyName System.Windows.Forms; $n = New-Object System.Windows.Forms.NotifyIcon; $n.Icon = [System.Drawing.SystemIcons]::Information; $n.Visible = $true; $n.ShowBalloonTip(5000, $env:PL_N_TITLE, $env:PL_N_BODY, [System.Windows.Forms.ToolTipIcon]::Info); Start-Sleep -Milliseconds 5200; $n.Dispose()"#;
                while let Ok((title, body)) = notif_rx.recv() {
                    use std::os::windows::process::CommandExt;
                    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                    let _ = std::process::Command::new("powershell.exe")
                        .args([
                            "-NoProfile",
                            "-NonInteractive",
                            "-WindowStyle",
                            "Hidden",
                            "-Command",
                            ps,
                        ])
                        .creation_flags(CREATE_NO_WINDOW)
                        .env("PL_N_TITLE", title)
                        .env("PL_N_BODY", body)
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .status();
                }
            });
        admin.set_event_notifier(Some(Arc::new(move |ev, ui_lang| {
            let is_zh = prismlink_host_core::tray::TrayLocale::resolve(ui_lang)
                == prismlink_host_core::tray::TrayLocale::Zh;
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
                let mut sig_shutdown = tokio::signal::windows::ctrl_shutdown().ok();
                let mut sig_close = tokio::signal::windows::ctrl_close().ok();
                let mut sig_logoff = tokio::signal::windows::ctrl_logoff().ok();
                let mut scm_tick = tokio::time::interval(std::time::Duration::from_millis(150));
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {
                        admin_c.request_shutdown();
                    }
                    _ = async {
                        if let Some(ref mut s) = sig_shutdown {
                            s.recv().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => {
                        info!("Received Windows CTRL_SHUTDOWN_EVENT; broadcasting graceful shutdown");
                        admin_c.request_shutdown_with_kind(
                            prismlink_host_core::HostShutdownKind::OsPowerOff,
                        );
                    }
                    _ = async {
                        if let Some(ref mut s) = sig_close {
                            s.recv().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => {
                        admin_c.request_shutdown_with_kind(
                            prismlink_host_core::HostShutdownKind::OsPowerOff,
                        );
                    }
                    _ = async {
                        if let Some(ref mut s) = sig_logoff {
                            s.recv().await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    } => {
                        admin_c.request_shutdown_with_kind(
                            prismlink_host_core::HostShutdownKind::OsPowerOff,
                        );
                    }
                    _ = async {
                        loop {
                            scm_tick.tick().await;
                            if crate::service_scm::service_stop_requested() {
                                break;
                            }
                        }
                    } => {
                        let kind = if crate::service_scm::service_shutdown_is_os_poweroff() {
                            prismlink_host_core::HostShutdownKind::OsPowerOff
                        } else {
                            prismlink_host_core::HostShutdownKind::ServiceStopped
                        };
                        admin_c.request_shutdown_with_kind(kind);
                    }
                }
                stop_c.store(true, std::sync::atomic::Ordering::Release);
            });
        }

        if enable_tray
            && let Ok(mut tray) = crate::tray::WindowsTray::create(&host_name, web_enabled, &admin)
        {
            // Keep tray event polling on the Windows OS main thread while bridging both Ctrl+C
            // and tray Quit / `/admin/api/shutdown` into `stop_flag` (R2-M9).
            let stop_c = stop_flag.clone();
            let admin_watch = running.admin_handle();
            rt.spawn(async move {
                admin_watch.wait_for_shutdown_request().await;
                stop_c.store(true, std::sync::atomic::Ordering::Release);
            });
            while !stop_flag.load(std::sync::atomic::Ordering::Acquire) {
                tray.poll_events(&admin, &rt_handle);
            }
        } else {
            rt.block_on(async {
                running.wait_for_shutdown_request().await;
            });
        }

        rt.block_on(running.shutdown());
        Ok(())
    }
}

#[cfg(target_os = "windows")]
pub use windows_impl::{WindowsCaptureRoute, collect_health_checks, run_host};

#[cfg(not(target_os = "windows"))]
pub fn run_host(_config: HostConfig) -> Result<(), HostError> {
    Err(HostError::Unsupported(
        "prismlink-host-windows is only supported on Windows targets".into(),
    ))
}
