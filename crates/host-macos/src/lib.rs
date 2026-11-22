#[cfg(not(target_os = "macos"))]
use prismlink_host_core::{HostConfig, HostError};

#[cfg(target_os = "macos")]
pub mod audio_sck;
#[cfg(target_os = "macos")]
pub mod clipboard_macos;
#[cfg(target_os = "macos")]
pub mod input_cg;
#[cfg(target_os = "macos")]
pub mod pipeline_sck_vt;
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

    /// Graceful degradation for virtual gamepads on macOS (DriverKit entitlement barrier noted in AGENTS.md).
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
        checks.push(PlatformHealthItem {
            component: "macos-coreaudio-plugin".into(),
            ok: true,
            detail: "CoreAudio AudioServerPlugIn virtual mic reserved (Phase 3)".into(),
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
            let input = Arc::new(MacOsInputInjector);
            let server = HostServer::new(config, PlatformOs::Macos, video_factory, input)?
                .with_audio(Arc::new(MacOsSckAudioBackend))
                .with_gamepad(Arc::new(MacOsUnsupportedGamepadInjector))
                .with_clipboard(Arc::new(MacOsPasteboardClipboard::new()))
                .with_virtual_display(Arc::new(MacOsCgVirtualDisplayBackend::new()))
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

        if enable_tray && let Ok(mut tray) = crate::tray::MacOsTray::create(&host_name, web_enabled)
        {
            // Drive macOS menu bar tray events directly on the AppKit main thread.
            while !stop_flag.load(std::sync::atomic::Ordering::Acquire) {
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

#[cfg(target_os = "macos")]
pub use macos_impl::{MacOsUnsupportedGamepadInjector, collect_health_checks, run_host};

#[cfg(not(target_os = "macos"))]
pub fn run_host(_config: HostConfig) -> Result<(), HostError> {
    Err(HostError::Unsupported(
        "prismlink-host-macos is only supported on macOS targets".into(),
    ))
}
