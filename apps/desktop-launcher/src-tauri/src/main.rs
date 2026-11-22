#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod desktop_integration;
mod discovery;
mod local_host;
mod session_ipc;
mod settings;

use std::path::Path;

use tauri::Manager;
use tracing_subscriber::EnvFilter;

fn main() {
    // Guardrail #1 & #4: Configure Linux Wayland WebKitGTK DMABUF compatibility BEFORE spawning
    // any threads or initializing GTK / WebKitGTK.
    #[cfg(target_os = "linux")]
    configure_linux_webkit_compat_before_threads();

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    tauri::Builder::default()
        .setup(|app| {
            desktop_integration::ensure_linux_desktop_integration();
            if let Some(win) = app.get_webview_window("main")
                && let Ok(icon) =
                    tauri::image::Image::from_bytes(include_bytes!("../icons/128x128.png"))
            {
                let _ = win.set_icon(icon);
            }
            Ok(())
        })
        .manage(session_ipc::SessionIpcState::default())
        .manage(local_host::LocalHostManager::default())
        .invoke_handler(tauri::generate_handler![
            discovery::list_hosts,
            discovery::update_known_host,
            discovery::remove_known_host,
            discovery::wake_host,
            discovery::parse_pair_uri_cmd,
            session_ipc::start_session,
            session_ipc::submit_session_pin,
            session_ipc::send_session_file,
            session_ipc::cancel_session_file,
            session_ipc::toggle_session_camera,
            session_ipc::cancel_session,
            local_host::local_host_status,
            local_host::start_local_host,
            local_host::stop_local_host,
            local_host::local_admin_request,
            settings::get_client_settings,
            settings::save_client_settings,
            settings::export_client_settings,
            settings::import_client_settings,
            settings::reset_client_settings,
            settings::list_local_audio_devices,
            settings::list_local_cameras,
        ])
        .on_window_event(|win, ev| {
            if let tauri::WindowEvent::CloseRequested { .. } = ev {
                let state = win.state::<session_ipc::SessionIpcState>();
                state.kill_active();
            }
        })
        .run(tauri::generate_context!())
        .expect("error while running PrismLink Desktop Launcher");
}

#[cfg(target_os = "linux")]
fn configure_linux_webkit_compat_before_threads() {
    let explicit_compat = std::env::var("PRISMLINK_WEBKIT_COMPAT")
        .is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    let is_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some();
    let has_nvidia =
        Path::new("/dev/nvidia0").exists() || Path::new("/proc/driver/nvidia").exists();

    if (explicit_compat || (is_wayland && has_nvidia))
        && std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none()
    {
        // SAFETY: Called at the very beginning of `fn main()` before any worker threads,
        // Tokio runtime, or GTK/WebKitGTK initialization takes place.
        unsafe {
            std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
        }
    }
}
