#[cfg(not(target_os = "windows"))]
use prismlink_host_core::{HostConfig, HostError};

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

    /// Windows capture backend priority locked by AGENTS.md:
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
            let input = Arc::new(WindowsInputInjector);
            let audio = Arc::new(WindowsWasapiAudioBackend);
            let gamepad = Arc::new(WindowsVigemGamepadInjector::new());
            let clipboard = Arc::new(Win32DelayedClipboard::new());
            let virtual_display = Arc::new(WindowsIddVirtualDisplayBackend::new());
            let server = HostServer::new(config, PlatformOs::Windows, video_factory, input)?
                .with_audio(audio)
                .with_gamepad(gamepad)
                .with_clipboard(clipboard)
                .with_virtual_display(virtual_display)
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
        let rt_handle = rt.handle().clone();
        let stop_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let stop_c = stop_flag.clone();
            let admin_c = admin.clone();
            rt.spawn(async move {
                let _ = tokio::signal::ctrl_c().await;
                admin_c.request_shutdown();
                stop_c.store(true, std::sync::atomic::Ordering::Release);
            });
        }

        if enable_tray
            && let Ok(mut tray) = crate::tray::WindowsTray::create(&host_name, web_enabled)
        {
            // Keep tray event polling on the Windows OS main thread while Tokio runs networking.
            let stop_c = stop_flag.clone();
            let (tx, mut rx) = tokio::sync::oneshot::channel::<()>();
            let admin_watch = running.admin_handle();
            rt.spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    if stop_c.load(std::sync::atomic::Ordering::Acquire) {
                        let _ = tx.send(());
                        break;
                    }
                    let _ = &admin_watch;
                }
            });
            while rx.try_recv().is_err() && !stop_flag.load(std::sync::atomic::Ordering::Acquire) {
                tray.poll_events(&admin, &rt_handle);
            }
        } else {
            rt.block_on(async {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = running.wait_for_shutdown_request() => {}
                }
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
