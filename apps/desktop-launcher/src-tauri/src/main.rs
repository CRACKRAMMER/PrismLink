#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod cli;
mod collaboration_clipboard;
mod collaboration_inbox;
mod daemon_ipc;
mod desktop_integration;
mod discovery;
mod global_shortcut;
mod host_access;
mod local_host;
mod session_ipc;
mod settings;

use std::ffi::OsString;
#[cfg(target_os = "linux")]
use std::path::Path;

use prismlink_host_core::tray::TrayLocale;
use tauri::menu::{MenuBuilder, MenuItemBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Listener, Manager};
use tracing_subscriber::EnvFilter;

#[derive(Debug, PartialEq, Eq)]
enum UnifiedSubcommand {
    Daemon(Vec<OsString>),
    Host(Vec<OsString>),
    Greeter(Vec<OsString>),
    Stream(Vec<OsString>),
    Cli(Vec<OsString>),
    Help,
    Version,
}

/// Inspect raw argv BEFORE initializing GTK/WebKitGTK/Tauri so background peer/host daemons,
/// SDDM greeter daemons, and isolated SDL3/Vulkan streaming players start with zero GUI overhead.
fn dispatch_subcommand(raw_args: &[OsString]) -> Option<UnifiedSubcommand> {
    let first = raw_args.get(1)?.to_str()?;
    match first {
        "daemon" => {
            let mut forwarded = Vec::with_capacity(raw_args.len().saturating_sub(1));
            forwarded.push(OsString::from("prismlink daemon"));
            forwarded.extend(raw_args.iter().skip(2).cloned());
            Some(UnifiedSubcommand::Daemon(forwarded))
        }
        "host" => {
            let mut forwarded = Vec::with_capacity(raw_args.len().saturating_sub(1));
            forwarded.push(OsString::from("prismlink host"));
            forwarded.extend(raw_args.iter().skip(2).cloned());
            Some(UnifiedSubcommand::Host(forwarded))
        }
        "greeter" => {
            let mut forwarded = Vec::with_capacity(raw_args.len());
            forwarded.push(OsString::from("prismlink greeter"));
            let has_flag = raw_args
                .iter()
                .skip(2)
                .any(|a| a.to_str() == Some("--system-greeter"));
            if !has_flag {
                forwarded.push(OsString::from("--system-greeter"));
            }
            forwarded.extend(raw_args.iter().skip(2).cloned());
            Some(UnifiedSubcommand::Greeter(forwarded))
        }
        "stream" | "connect" => {
            let mut forwarded = Vec::with_capacity(raw_args.len().saturating_sub(1));
            forwarded.push(OsString::from("prismlink stream"));
            forwarded.extend(raw_args.iter().skip(2).cloned());
            Some(UnifiedSubcommand::Stream(forwarded))
        }
        "config" | "status" | "peers" | "clipboard" | "adb" => {
            let mut forwarded = Vec::with_capacity(raw_args.len());
            forwarded.push(OsString::from("prismlink"));
            forwarded.extend(raw_args.iter().skip(1).cloned());
            Some(UnifiedSubcommand::Cli(forwarded))
        }
        "-h" | "--help" | "help" => Some(UnifiedSubcommand::Help),
        "-V" | "--version" | "version" => Some(UnifiedSubcommand::Version),
        _ => None,
    }
}

fn print_unified_help() {
    println!(
        "PrismLink v{ver} — Unified ultra-low-latency remote desktop & cross-device collaboration\n\
         \n\
         USAGE:\n\
         \x20 prismlink                        Launch the unified PrismLink desktop app (GUI workbench)\n\
         \x20 prismlink --clipboard            Summon/toggle standalone clipboard history popup\n\
         \x20 prismlink daemon [OPTIONS]       Run persistent user-session collaboration & control-plane daemon\n\
         \x20 prismlink host [OPTIONS]         Run headless remote-control host daemon (~30 MB RAM)\n\
         \x20 prismlink greeter [OPTIONS]      Run Linux SDDM/plasmalogin DRM/KMS greeter daemon\n\
         \x20 prismlink stream [OPTIONS]       Run native zero-copy SDL3 + Vulkan/wgpu streaming player\n\
         \x20 prismlink config <SUBCOMMAND>    Manage client.toml, host.toml & daemon.toml (path|init|show|get|set|validate)\n\
         \x20 prismlink status [--json]        Show live Host and Collaboration Daemon status\n\
         \x20 prismlink peers <SUBCOMMAND>     Manage paired peers (list|connect|reconnect|rename|revoke)\n\
         \x20 prismlink clipboard [SUBCMD]     Toggle popup or inspect/push/apply/clear clipboard history\n\
         \x20 prismlink adb <SUBCOMMAND>       Wireless/USB ADB activation helper (discover|pair|activate|usb)\n\
         \n\
         Run `prismlink <subcommand> --help` for full options of each mode.",
        ver = env!("CARGO_PKG_VERSION")
    );
}

fn show_main_window(app: &tauri::AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

struct ClipboardPopupPinned(std::sync::atomic::AtomicBool);

pub(crate) fn toggle_clipboard_window(app: &tauri::AppHandle) {
    let handle = app.clone();
    let work = move || {
        if let Some(win) = handle.get_webview_window("clipboard") {
            if win.is_visible().unwrap_or(false) {
                let _ = win.hide();
            } else {
                let _ = win.show();
                let _ = win.unminimize();
                let _ = win.set_focus();
                let _ = win.emit("prismlink-clipboard-refresh", ());
            }
            return;
        }
        let url = tauri::WebviewUrl::App("index.html#clipboard-popup".into());
        let builder = tauri::WebviewWindowBuilder::new(&handle, "clipboard", url)
            .title("PrismLink Clipboard")
            .inner_size(420.0, 560.0)
            .min_inner_size(340.0, 400.0)
            .decorations(false)
            .always_on_top(true)
            .skip_taskbar(true)
            .resizable(true)
            .visible(true)
            .focused(true);
        if let Ok(win) = builder.build() {
            let _ = win.set_focus();
            let _ = win.emit("prismlink-clipboard-refresh", ());
        }
    };
    #[cfg(target_os = "linux")]
    gio::glib::idle_add_once(work);
    #[cfg(not(target_os = "linux"))]
    let _ = app.run_on_main_thread(work);
}

#[tauri::command]
fn toggle_clipboard_popup(app: tauri::AppHandle) {
    toggle_clipboard_window(&app);
}

#[tauri::command]
fn set_clipboard_popup_pinned(app: tauri::AppHandle, pinned: bool) {
    app.state::<ClipboardPopupPinned>()
        .0
        .store(pinned, std::sync::atomic::Ordering::Release);
    if let Some(win) = app.get_webview_window("clipboard") {
        let _ = win.set_always_on_top(true);
    }
}

#[tauri::command]
fn show_collaboration_window(app: tauri::AppHandle) {
    show_main_window(&app);
}

#[tauri::command]
async fn open_external_url(url: String) -> Result<(), String> {
    let trimmed = url.trim();
    if !trimmed.starts_with("https://") {
        return Err("Only HTTPS URLs are permitted".into());
    }
    if prismlink_peer_daemon::platform_adapters::open_validated_url_in_browser(trimmed).await {
        Ok(())
    } else {
        Err("Failed to open external URL in system browser".into())
    }
}

#[tauri::command]
async fn check_app_update(
    mode: Option<String>,
    include_prerelease: Option<bool>,
) -> prismlink_net::AppUpdateCheckResult {
    prismlink_net::check_github_app_update(
        env!("CARGO_PKG_VERSION"),
        mode.as_deref().unwrap_or("desktop"),
        include_prerelease.unwrap_or(false),
    )
    .await
}

#[cfg(target_os = "linux")]
struct GuiTrayLockGuard(std::sync::Mutex<Option<std::fs::File>>);

#[cfg(target_os = "linux")]
fn release_linux_gui_tray_lock(app: &tauri::AppHandle) {
    if let Some(guard) = app.try_state::<GuiTrayLockGuard>()
        && let Ok(mut slot) = guard.0.lock()
    {
        *slot = None;
    }
}

struct TrayAvailable(std::sync::atomic::AtomicBool);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CloseAction {
    Hide,
    Minimize,
    Exit,
}

fn close_action(service: bool, streams: bool, to_tray: bool, tray_available: bool) -> CloseAction {
    if (service || streams) && to_tray && tray_available {
        CloseAction::Hide
    } else if streams || (cfg!(target_os = "linux") && service && to_tray) {
        // With no usable tray, leave a taskbar entry to restore the window.
        CloseAction::Minimize
    } else {
        CloseAction::Exit
    }
}

fn minimize_on_close() -> bool {
    settings::get_client_settings()
        .map(|s| s.ui.minimize_to_tray_on_close)
        .unwrap_or(true)
}

fn defer_window_change(app: &tauri::AppHandle, action: CloseAction) {
    let handle = app.clone();
    let change = move || {
        let Some(window) = handle.get_webview_window("main") else {
            return;
        };
        if action == CloseAction::Hide
            && handle
                .state::<TrayAvailable>()
                .0
                .load(std::sync::atomic::Ordering::Acquire)
        {
            if window.is_fullscreen().unwrap_or(false) {
                let _ = window.set_fullscreen(false);
            }
            if window.hide().is_ok() {
                return;
            }
        }
        let _ = window.minimize();
    };
    // run_on_main_thread can run inline from a GTK close callback. Wait until
    // GTK has finished processing the close before hiding a Wayland surface.
    #[cfg(target_os = "linux")]
    gio::glib::idle_add_once(change);
    #[cfg(not(target_os = "linux"))]
    let _ = app.run_on_main_thread(change);
}

// The indicator library can load even when the desktop has no tray host.
#[cfg(target_os = "linux")]
fn watch_linux_tray(app: tauri::AppHandle) {
    use std::sync::atomic::Ordering;
    gio::bus_get(gio::BusType::Session, gio::Cancellable::NONE, move |bus| {
        let Ok(bus) = bus else { return };
        let available = app.clone();
        gio::bus_watch_name_on_connection(
            &bus,
            "org.kde.StatusNotifierWatcher",
            gio::BusNameWatcherFlags::NONE,
            move |_, _, _| {
                available
                    .state::<TrayAvailable>()
                    .0
                    .store(true, Ordering::Release)
            },
            move |_, _| {
                if app.state::<TrayAvailable>().0.swap(false, Ordering::AcqRel)
                    && let Some(window) = app.get_webview_window("main")
                    && matches!(window.is_visible(), Ok(false))
                {
                    let _ = window.show();
                    let _ = window.minimize();
                }
            },
        );
    });
}

#[cfg(target_os = "linux")]
fn acquire_linux_gui_tray_lock() -> Option<std::fs::File> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let lock_path = if let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR")
        && !dir.is_empty()
    {
        std::path::PathBuf::from(dir).join("prismlink-gui-tray.lock")
    } else if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        let cache_dir = std::path::PathBuf::from(home)
            .join(".cache")
            .join("prismlink");
        let _ = std::fs::create_dir_all(&cache_dir);
        let _ = std::fs::set_permissions(&cache_dir, std::fs::Permissions::from_mode(0o700));
        cache_dir.join("prismlink-gui-tray.lock")
    } else {
        let uid = unsafe { libc::geteuid() };
        std::env::temp_dir().join(format!("prismlink-gui-tray-{uid}.lock"))
    };
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&lock_path)
        .ok()?;
    file.try_lock().ok()?;
    Some(file)
}

#[cfg(target_os = "linux")]
fn load_linux_indicator<T>(open: impl FnMut(&'static str) -> Option<T>) -> std::io::Result<T> {
    // Match libappindicator-sys 0.9 with its backcompat feature. Its lazy
    // loader panics instead of returning a TrayIconBuilder error if all fail.
    [
        "libayatana-appindicator3.so.1",
        "libappindicator3.so.1",
        "libayatana-appindicator3.so",
        "libappindicator3.so",
    ]
    .into_iter()
    .find_map(open)
    .ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "Install Ayatana AppIndicator or AppIndicator for GTK 3 to enable the tray icon",
        )
    })
}

fn launcher_tray_labels(lang: TrayLocale) -> [&'static str; 10] {
    [
        lang.open(),
        lang.text("Toggle Remote Control", "切换远程控制"),
        lang.text("Remote Access PIN && QR", "生成远控配对码和二维码"),
        lang.text("Collaboration", "跨端协同"),
        lang.text("Clipboard History", "剪贴板历史"),
        lang.text("Pause / Resume Collaboration", "暂停或恢复协同"),
        lang.text("Previous Track", "上一曲"),
        lang.text("Play / Pause", "播放或暂停"),
        lang.text("Next Track", "下一曲"),
        #[cfg(target_os = "linux")]
        lang.text("Quit PrismLink Launcher", "退出 PrismLink 界面"),
        #[cfg(not(target_os = "linux"))]
        lang.text("Quit PrismLink", "退出 PrismLink"),
    ]
}

fn setup_unified_tray(
    app: &tauri::App,
    lang: TrayLocale,
) -> Result<(), Box<dyn std::error::Error>> {
    // Keep the handle alive until the tray backend has acquired its own.
    #[cfg(target_os = "linux")]
    let _indicator = load_linux_indicator(|name| {
        // SAFETY: Only load the fixed GTK 3 libraries used by the tray backend,
        // on the same GTK main thread on which it would initialize them.
        unsafe { libloading::Library::new(name) }.ok()
    })?;

    let [open, toggle, pin, hub, clip, sync, prev, play, next, quit] = launcher_tray_labels(lang);
    let open_item = MenuItemBuilder::with_id("open", open).build(app)?;
    let toggle_host_item = MenuItemBuilder::with_id("toggle_host", toggle).build(app)?;
    let pin_item = MenuItemBuilder::with_id("pin_qr", pin).build(app)?;
    let hub_item = MenuItemBuilder::with_id("collaboration", hub).build(app)?;
    let clip_item = MenuItemBuilder::with_id("clipboard_popup", clip).build(app)?;
    let sync_item = MenuItemBuilder::with_id("toggle_sync", sync).build(app)?;
    let prev_item = MenuItemBuilder::with_id("media_previous", prev).build(app)?;
    let play_item = MenuItemBuilder::with_id("media_play", play).build(app)?;
    let next_item = MenuItemBuilder::with_id("media_next", next).build(app)?;
    let quit_item = MenuItemBuilder::with_id("quit", quit).build(app)?;

    let menu = MenuBuilder::new(app)
        .item(&open_item)
        .item(&toggle_host_item)
        .item(&pin_item)
        .separator()
        .item(&hub_item)
        .item(&clip_item)
        .item(&sync_item)
        .separator()
        .item(&prev_item)
        .item(&play_item)
        .item(&next_item)
        .separator()
        .item(&quit_item)
        .build()?;

    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/128x128.png"))?;

    TrayIconBuilder::with_id("com.crackrammer.prismlink")
        .icon(icon)
        .tooltip("PrismLink")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_main_window(app),
            "toggle_host" => {
                show_main_window(app);
                let _ = app.emit("prismlink-tray-action", "toggle_host");
            }
            "pin_qr" => {
                show_main_window(app);
                let _ = app.emit("prismlink-tray-action", "pin_qr");
            }
            "clipboard_popup" => toggle_clipboard_window(app),
            action @ ("collaboration" | "toggle_sync" | "media_previous" | "media_play"
            | "media_next") => {
                if action == "collaboration" {
                    show_main_window(app);
                }
                let _ = app.emit("prismlink-tray-action", action);
            }
            "quit" => {
                // A Linux host owns its own tray and can outlive the launcher.
                // Detach it before Exit performs the usual child cleanup.
                #[cfg(target_os = "linux")]
                if minimize_on_close() {
                    app.state::<local_host::LocalHostManager>()
                        .detach_managed_child();
                }
                app.exit(0);
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)?;

    // The webview reports the resolved language, including live OS language changes.
    let items = [
        open_item,
        toggle_host_item,
        pin_item,
        hub_item,
        clip_item,
        sync_item,
        prev_item,
        play_item,
        next_item,
        quit_item,
    ];
    app.listen("prismlink-tray-locale", move |event| {
        let lang = match serde_json::from_str::<&str>(event.payload()) {
            Ok("zh-CN") => TrayLocale::Zh,
            Ok("en") => TrayLocale::En,
            _ => return,
        };
        for (item, text) in items.iter().zip(launcher_tray_labels(lang)) {
            if let Err(error) = item.set_text(text) {
                tracing::warn!(%error, "Could not update tray label");
            }
        }
    });

    #[cfg(target_os = "linux")]
    if let Some(lock_file) = acquire_linux_gui_tray_lock() {
        app.manage(GuiTrayLockGuard(std::sync::Mutex::new(Some(lock_file))));
    }

    Ok(())
}

#[cfg(target_os = "windows")]
fn attach_windows_parent_console_for_cli() {
    use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

fn main() {
    let raw_args: Vec<OsString> = std::env::args_os().collect();
    if let Some(subcmd) = dispatch_subcommand(&raw_args) {
        #[cfg(target_os = "windows")]
        attach_windows_parent_console_for_cli();
        match subcmd {
            UnifiedSubcommand::Daemon(args) => {
                if let Err(e) = daemon_ipc::run_daemon_cli(args) {
                    eprintln!("prismlink daemon error: {e}");
                    std::process::exit(1);
                }
                return;
            }
            UnifiedSubcommand::Host(args) | UnifiedSubcommand::Greeter(args) => {
                let default_user_host = !args.iter().any(|arg| {
                    let value = arg.to_string_lossy();
                    matches!(
                        value.as_ref(),
                        "--system-greeter" | "--data-dir" | "--help" | "-h" | "--version" | "-V"
                    ) || value.starts_with("--data-dir=")
                });
                if default_user_host && let Err(e) = daemon_ipc::initialize_device_identity() {
                    eprintln!("Failed to initialize PrismLink device identity: {e}");
                    std::process::exit(1);
                }
                if let Err(e) = prismlink_host_bin::run_host_cli(args) {
                    eprintln!("prismlink host error: {e}");
                    std::process::exit(1);
                }
                return;
            }
            UnifiedSubcommand::Stream(args) => {
                if let Err(e) = daemon_ipc::initialize_device_identity() {
                    eprintln!("Failed to initialize PrismLink device identity: {e}");
                    std::process::exit(1);
                }
                if let Err(e) = prismlink_client_desktop::run_stream_cli(args) {
                    eprintln!("prismlink stream error: {e}");
                    std::process::exit(1);
                }
                return;
            }
            UnifiedSubcommand::Cli(args) => {
                if let Err(e) = cli::run_cli(args) {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
                return;
            }
            UnifiedSubcommand::Help => {
                print_unified_help();
                return;
            }
            UnifiedSubcommand::Version => {
                println!("prismlink {}", env!("CARGO_PKG_VERSION"));
                return;
            }
        }
    }

    // Guardrail #1 & #4: Configure Linux Wayland WebKitGTK DMABUF compatibility BEFORE spawning
    // any threads or initializing GTK / WebKitGTK.
    #[cfg(target_os = "linux")]
    configure_linux_webkit_compat_before_threads();

    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .try_init();

    let launch_clipboard_only = raw_args
        .iter()
        .skip(1)
        .any(|a| a.to_str() == Some("--clipboard"));
    let builder = tauri::Builder::default();
    // Only the launcher is single-instance across Linux, Windows, and macOS.
    // Daemon, host, stream, and CLI subcommands have already returned above.
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, argv, _| {
        if argv.iter().any(|a| a == "--clipboard") {
            toggle_clipboard_window(app);
        } else {
            show_main_window(app);
        }
    }));
    builder
        .setup(move |app| {
            daemon_ipc::initialize_device_identity().map_err(std::io::Error::other)?;
            desktop_integration::ensure_linux_desktop_integration();
            tauri::async_runtime::spawn(host_access::watch(app.handle().clone()));
            tauri::async_runtime::spawn(daemon_ipc::watch_daemon_events(app.handle().clone()));
            let daemon_cfg = prismlink_peer_daemon::DaemonConfig::load_from_path(
                &prismlink_peer_daemon::default_daemon_config_path(),
            )
            .unwrap_or_default();
            global_shortcut::register_clipboard_hotkey(
                app.handle().clone(),
                daemon_cfg.clipboard_hotkey,
            );
            if launch_clipboard_only {
                if let Some(main_win) = app.get_webview_window("main") {
                    let _ = main_win.hide();
                }
                toggle_clipboard_window(app.handle());
            }
            if let Some(win) = app.get_webview_window("main")
                && let Ok(icon) =
                    tauri::image::Image::from_bytes(include_bytes!("../icons/128x128.png"))
            {
                let _ = win.set_icon(icon);
            }
            let settings = settings::get_client_settings();
            let lang = TrayLocale::resolve(settings.as_ref().map_or("system", |s| s.ui.locale.as_str()));
            match setup_unified_tray(app, lang) {
                Ok(()) => {
                    #[cfg(target_os = "linux")]
                    watch_linux_tray(app.handle().clone());
                    #[cfg(not(target_os = "linux"))]
                    app.state::<TrayAvailable>()
                        .0
                        .store(true, std::sync::atomic::Ordering::Release);
                }
                Err(e) => {
                    tracing::warn!(error = %e, "System tray unavailable; continuing without tray icon");
                }
            }
            if let Ok(loaded) = settings {
                settings::apply_window_display_mode(app.handle(), &loaded.ui.gui_display_mode);
                // Honor remembered "Allow Remote Control" preference (defaults to false on first install).
                if loaded.ui.allow_remote_control {
                    let handle = app.handle().clone();
                    tauri::async_runtime::spawn(async move {
                        let mgr = handle.state::<local_host::LocalHostManager>();
                        if let Err(e) = local_host::start_local_host_inner(mgr.inner()).await {
                            tracing::warn!(error = %e, "Auto-resume local remote control host failed");
                        }
                    });
                }
            }
            Ok(())
        })
        .manage(session_ipc::SessionIpcState::default())
        .manage(local_host::LocalHostManager::default())
        .manage(TrayAvailable(std::sync::atomic::AtomicBool::new(false)))
        .manage(ClipboardPopupPinned(std::sync::atomic::AtomicBool::new(false)))
        .invoke_handler(tauri::generate_handler![
            discovery::list_hosts,
            discovery::update_known_host,
            discovery::remove_known_host,
            discovery::wake_host,
            discovery::parse_pair_uri_cmd,
            session_ipc::start_session,
            session_ipc::list_active_sessions,
            session_ipc::submit_session_pin,
            session_ipc::submit_session_password,
            session_ipc::send_session_file,
            session_ipc::cancel_session_file,
            session_ipc::toggle_session_camera,
            session_ipc::focus_session,
            session_ipc::cancel_session,
            check_app_update,
            local_host::local_host_status,
            local_host::start_local_host,
            local_host::stop_local_host,
            local_host::get_host_autostart,
            local_host::set_host_autostart,
            local_host::local_admin_request,
            settings::get_client_settings,
            settings::save_client_settings,
            settings::export_client_settings,
            settings::import_client_settings,
            settings::reset_client_settings,
            settings::list_local_audio_devices,
            settings::list_local_cameras,
            settings::list_local_monitors,
            settings::check_macos_accessibility,
            settings::request_macos_accessibility,
            settings::reset_macos_accessibility,
            show_collaboration_window,
            toggle_clipboard_popup,
            set_clipboard_popup_pinned,
            global_shortcut::get_clipboard_hotkey_status,
            open_external_url,
            daemon_ipc::daemon_get_status,
            daemon_ipc::daemon_set_collaboration,
            daemon_ipc::daemon_connect_peer,
            daemon_ipc::daemon_pick_file,
            daemon_ipc::daemon_list_paired_devices,
            daemon_ipc::daemon_issue_pin,
            daemon_ipc::daemon_update_peer_acl,
            daemon_ipc::daemon_revoke_peer,
            daemon_ipc::daemon_rename_peer,
            daemon_ipc::daemon_set_local_device_name,
            daemon_ipc::daemon_reconnect_all,
            daemon_ipc::daemon_get_config,
            daemon_ipc::daemon_patch_config,
            daemon_ipc::daemon_update_config,
            daemon_ipc::daemon_ring_peer,
            daemon_ipc::daemon_list_pending_approvals,
            daemon_ipc::daemon_resolve_media_approval,
            daemon_ipc::daemon_plugin_action,
        ])
        .on_window_event(|win, ev| {
            if win.label() == "clipboard" {
                match ev {
                    tauri::WindowEvent::CloseRequested { api, .. } => {
                        api.prevent_close();
                        let _ = win.hide();
                    }
                    tauri::WindowEvent::Focused(false) => {
                        let pinned = win
                            .state::<ClipboardPopupPinned>()
                            .0
                            .load(std::sync::atomic::Ordering::Acquire);
                        if !pinned {
                            let _ = win.hide();
                        }
                    }
                    _ => {}
                }
                return;
            }
            if let tauri::WindowEvent::CloseRequested { api, .. } = ev {
                let action = close_action(
                    win.state::<local_host::LocalHostManager>().is_host_running() || daemon_ipc::collaboration_active(),
                    !win.state::<session_ipc::SessionIpcState>().list_active().is_empty(),
                    minimize_on_close(),
                    win.state::<TrayAvailable>().0.load(std::sync::atomic::Ordering::Acquire),
                );
                match action {
                    CloseAction::Hide | CloseAction::Minimize => {
                        api.prevent_close();
                        defer_window_change(win.app_handle(), action);
                    }
                    CloseAction::Exit => win.app_handle().exit(0),
                }
            }
        })
        .build(tauri::generate_context!())
        .expect("error while building PrismLink")
        .run(|app_handle, event| match event {
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen {
                has_visible_windows: false,
                ..
            } => {
                show_main_window(app_handle);
            }
            tauri::RunEvent::Exit => {
                app_handle.state::<session_ipc::SessionIpcState>().kill_all();
                app_handle
                    .state::<local_host::LocalHostManager>()
                    .shutdown_managed_child();
                #[cfg(target_os = "linux")]
                release_linux_gui_tray_lock(app_handle);
            }
            _ => {}
        });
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

#[cfg(test)]
mod tests {
    #[test]
    fn close_keeps_the_launcher_for_enabled_services_or_active_streams() {
        use CloseAction::*;
        assert_eq!(close_action(true, false, true, true), Hide);
        assert_eq!(close_action(false, true, true, true), Hide);
        assert_eq!(close_action(true, true, true, true), Hide);
        assert_eq!(close_action(false, false, true, true), Exit);
        assert_eq!(close_action(true, false, false, true), Exit);
        assert_eq!(close_action(true, true, false, true), Minimize);
        assert_eq!(close_action(false, true, true, false), Minimize);
        #[cfg(target_os = "linux")]
        assert_eq!(close_action(true, false, true, false), Minimize);
    }

    #[test]
    fn launcher_tray_localizes_each_action_in_menu_order() {
        assert_eq!(
            super::launcher_tray_labels(super::TrayLocale::Zh),
            [
                "打开 PrismLink",
                "切换远程控制",
                "生成远控配对码和二维码",
                "跨端协同",
                "剪贴板历史",
                "暂停或恢复协同",
                "上一曲",
                "播放或暂停",
                "下一曲",
                #[cfg(target_os = "linux")]
                "退出 PrismLink 界面",
                #[cfg(not(target_os = "linux"))]
                "退出 PrismLink",
            ]
        );
        assert_eq!(
            super::launcher_tray_labels(super::TrayLocale::En)[1],
            "Toggle Remote Control"
        );
    }

    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn missing_indicator_returns_an_error_before_creating_a_tray() {
        let err = load_linux_indicator(|_| None::<()>).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn indicator_prefers_versioned_libraries_and_supports_legacy_names() {
        let first = load_linux_indicator(Some).unwrap();
        assert_eq!(first, "libayatana-appindicator3.so.1");
        let alternative = load_linux_indicator(|name| {
            (name == "libappindicator3.so.1" || name == "libayatana-appindicator3.so")
                .then_some(name)
        })
        .unwrap();
        assert_eq!(alternative, "libappindicator3.so.1");
        assert!(load_linux_indicator(|name| (name == "libappindicator3.so").then_some(())).is_ok());
    }

    fn os_args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    #[test]
    fn unified_subcommand_dispatcher_routes_all_modes_cleanly() {
        assert_eq!(dispatch_subcommand(&os_args(&["prismlink"])), None);
        assert_eq!(
            dispatch_subcommand(&os_args(&["prismlink", "daemon", "--port", "48990"])),
            Some(UnifiedSubcommand::Daemon(os_args(&[
                "prismlink daemon",
                "--port",
                "48990"
            ])))
        );
        assert_eq!(
            dispatch_subcommand(&os_args(&["prismlink", "host", "--enable-web"])),
            Some(UnifiedSubcommand::Host(os_args(&[
                "prismlink host",
                "--enable-web"
            ])))
        );
        assert_eq!(
            dispatch_subcommand(&os_args(&["prismlink", "greeter", "--no-admin"])),
            Some(UnifiedSubcommand::Greeter(os_args(&[
                "prismlink greeter",
                "--system-greeter",
                "--no-admin"
            ])))
        );
        assert_eq!(
            dispatch_subcommand(&os_args(&["prismlink", "stream", "--session-ipc"])),
            Some(UnifiedSubcommand::Stream(os_args(&[
                "prismlink stream",
                "--session-ipc"
            ])))
        );
        assert_eq!(
            dispatch_subcommand(&os_args(&["prismlink", "config", "path", "--json"])),
            Some(UnifiedSubcommand::Cli(os_args(&[
                "prismlink",
                "config",
                "path",
                "--json"
            ])))
        );
        assert_eq!(
            dispatch_subcommand(&os_args(&["prismlink", "status"])),
            Some(UnifiedSubcommand::Cli(os_args(&["prismlink", "status"])))
        );
        assert_eq!(
            dispatch_subcommand(&os_args(&["prismlink", "peers", "reconnect"])),
            Some(UnifiedSubcommand::Cli(os_args(&[
                "prismlink",
                "peers",
                "reconnect"
            ])))
        );
        assert_eq!(
            dispatch_subcommand(&os_args(&["prismlink", "adb", "discover"])),
            Some(UnifiedSubcommand::Cli(os_args(&[
                "prismlink",
                "adb",
                "discover"
            ])))
        );
        assert_eq!(
            dispatch_subcommand(&os_args(&["prismlink", "--help"])),
            Some(UnifiedSubcommand::Help)
        );
        assert_eq!(
            dispatch_subcommand(&os_args(&["prismlink", "--version"])),
            Some(UnifiedSubcommand::Version)
        );
    }
}
