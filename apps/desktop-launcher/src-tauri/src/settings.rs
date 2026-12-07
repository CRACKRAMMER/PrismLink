#[cfg(target_os = "linux")]
use std::process::Command;

use prismlink_client_core::{ClientSettings, default_client_settings_path};
use serde::Serialize;
use tauri::Manager;

pub fn apply_window_display_mode(app: &tauri::AppHandle, mode: &str) {
    let Some(win) = app.get_webview_window("main") else {
        return;
    };
    match mode.trim().to_ascii_lowercase().as_str() {
        "fullscreen" => {
            let _ = win.set_fullscreen(true);
        }
        "maximized" => {
            let _ = win.set_fullscreen(false);
            let _ = win.maximize();
        }
        _ => {
            let _ = win.set_fullscreen(false);
            let _ = win.unmaximize();
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalAudioDevicesDto {
    pub outputs: Vec<String>,
    pub inputs: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalCameraDto {
    pub id: String,
    pub name: String,
    pub synthetic: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalMonitorDto {
    pub id: String,
    pub index: usize,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_rate_hz: Option<u32>,
    pub x: i32,
    pub y: i32,
    pub scale_factor: f64,
    pub is_primary: bool,
    pub is_current: bool,
}

/// Resolve a user monitor selector (`None` / `"auto"` / `"primary"` / `"display:<idx>:<name>"` /
/// numeric index / name substring) against the enumerated local monitors.
pub fn resolve_monitor_for_selector<'a>(
    monitors: &'a [LocalMonitorDto],
    selector: Option<&str>,
) -> Option<&'a LocalMonitorDto> {
    if monitors.is_empty() {
        return None;
    }
    let primary_or_current = monitors
        .iter()
        .find(|m| m.is_current)
        .or_else(|| monitors.iter().find(|m| m.is_primary))
        .unwrap_or(&monitors[0]);
    let raw = selector.map(str::trim).unwrap_or("");
    if raw.is_empty() || raw.eq_ignore_ascii_case("auto") {
        return Some(primary_or_current);
    }
    if raw.eq_ignore_ascii_case("primary") {
        return Some(
            monitors
                .iter()
                .find(|m| m.is_primary)
                .unwrap_or(&monitors[0]),
        );
    }
    if let Some(exact) = monitors.iter().find(|m| m.id.eq_ignore_ascii_case(raw)) {
        return Some(exact);
    }
    if let Some(rest) = raw.strip_prefix("display:") {
        let (idx_part, name_part) = match rest.split_once(':') {
            Some((i, n)) => (i.trim(), n.trim()),
            None => (rest.trim(), ""),
        };
        let parsed_idx = idx_part.parse::<usize>().ok();
        if !name_part.is_empty() {
            if let Some(idx) = parsed_idx
                && let Some(m) = monitors.get(idx)
                && m.name.eq_ignore_ascii_case(name_part)
            {
                return Some(m);
            }
            if let Some(m) = monitors
                .iter()
                .find(|m| m.name.eq_ignore_ascii_case(name_part))
            {
                return Some(m);
            }
            let lower = name_part.to_ascii_lowercase();
            if let Some(m) = monitors
                .iter()
                .find(|m| m.name.to_ascii_lowercase().contains(&lower))
            {
                return Some(m);
            }
        }
        if let Some(idx) = parsed_idx
            && let Some(m) = monitors.get(idx)
        {
            return Some(m);
        }
        return Some(primary_or_current);
    }
    if let Ok(idx) = raw.parse::<usize>()
        && let Some(m) = monitors.get(idx)
    {
        return Some(m);
    }
    let lower = raw.to_ascii_lowercase();
    monitors
        .iter()
        .find(|m| m.name.eq_ignore_ascii_case(raw))
        .or_else(|| {
            monitors
                .iter()
                .find(|m| m.name.to_ascii_lowercase().contains(&lower))
        })
        .or(Some(primary_or_current))
}

#[derive(Debug, Clone, Serialize)]
pub struct MacosAccessibilityDto {
    pub supported: bool,
    pub granted: bool,
}

#[derive(Debug, Clone)]
struct ProbedDisplayRate {
    name: Option<String>,
    width: u32,
    height: u32,
    hz: u32,
}

#[cfg(target_os = "macos")]
fn probe_os_monitor_refresh_rates() -> Vec<ProbedDisplayRate> {
    use std::ffi::c_void;
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGGetActiveDisplayList(
            max_displays: u32,
            active_displays: *mut u32,
            display_count: *mut u32,
        ) -> i32;
        fn CGDisplayCopyDisplayMode(display: u32) -> *mut c_void;
        fn CGDisplayModeGetPixelWidth(mode: *mut c_void) -> usize;
        fn CGDisplayModeGetPixelHeight(mode: *mut c_void) -> usize;
        fn CGDisplayModeGetRefreshRate(mode: *mut c_void) -> f64;
        fn CGDisplayModeRelease(mode: *mut c_void);
    }
    let mut ids = [0u32; 16];
    let mut count = 0u32;
    if unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) } != 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for &did in &ids[..(count as usize).min(ids.len())] {
        let mode = unsafe { CGDisplayCopyDisplayMode(did) };
        if mode.is_null() {
            continue;
        }
        let w = unsafe { CGDisplayModeGetPixelWidth(mode) } as u32;
        let h = unsafe { CGDisplayModeGetPixelHeight(mode) } as u32;
        let rate = unsafe { CGDisplayModeGetRefreshRate(mode) };
        unsafe { CGDisplayModeRelease(mode) };
        let hz = if rate >= 15.0 {
            (rate.round() as u32).clamp(15, 360)
        } else {
            // Built-in Apple displays can report 0.0 for default 60 Hz LCD panels
            60
        };
        out.push(ProbedDisplayRate {
            name: None,
            width: w,
            height: h,
            hz,
        });
    }
    out
}

#[cfg(target_os = "windows")]
fn probe_os_monitor_refresh_rates() -> Vec<ProbedDisplayRate> {
    const ENUM_CURRENT_SETTINGS: u32 = u32::MAX;
    const DISPLAY_DEVICE_ACTIVE: u32 = 0x0000_0001;

    #[repr(C)]
    #[allow(dead_code)]
    struct DisplayDeviceW {
        cb: u32,
        device_name: [u16; 32],
        device_string: [u16; 128],
        state_flags: u32,
        device_id: [u16; 128],
        device_key: [u16; 128],
    }

    #[repr(C)]
    #[allow(dead_code)]
    struct DevModeW {
        dm_device_name: [u16; 32],
        dm_spec_version: u16,
        dm_driver_version: u16,
        dm_size: u16,
        dm_driver_extra: u16,
        dm_fields: u32,
        dm_position_x: i32,
        dm_position_y: i32,
        dm_display_orientation: u32,
        dm_display_fixed_output: u32,
        dm_color: i16,
        dm_duplex: i16,
        dm_y_resolution: i16,
        dm_tt_option: i16,
        dm_collate: i16,
        dm_form_name: [u16; 32],
        dm_log_pixels: u16,
        dm_bits_per_pel: u32,
        dm_pels_width: u32,
        dm_pels_height: u32,
        dm_display_flags: u32,
        dm_display_frequency: u32,
        dm_icm_method: u32,
        dm_icm_intent: u32,
        dm_media_type: u32,
        dm_dither_type: u32,
        dm_reserved1: u32,
        dm_reserved2: u32,
        dm_panning_width: u32,
        dm_panning_height: u32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn EnumDisplayDevicesW(
            device: *const u16,
            dev_num: u32,
            display_device: *mut DisplayDeviceW,
            flags: u32,
        ) -> i32;
        fn EnumDisplaySettingsW(
            device_name: *const u16,
            mode_num: u32,
            dev_mode: *mut DevModeW,
        ) -> i32;
    }

    let mut out = Vec::new();
    for idx in 0u32..16 {
        let mut dd: DisplayDeviceW = unsafe { std::mem::zeroed() };
        dd.cb = std::mem::size_of::<DisplayDeviceW>() as u32;
        if unsafe { EnumDisplayDevicesW(std::ptr::null(), idx, &mut dd, 0) } == 0 {
            break;
        }
        if (dd.state_flags & DISPLAY_DEVICE_ACTIVE) == 0 {
            continue;
        }
        let mut dm: DevModeW = unsafe { std::mem::zeroed() };
        dm.dm_size = std::mem::size_of::<DevModeW>() as u16;
        if unsafe { EnumDisplaySettingsW(dd.device_name.as_ptr(), ENUM_CURRENT_SETTINGS, &mut dm) }
            != 0
            && dm.dm_display_frequency >= 15
        {
            let nul = dd
                .device_name
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(dd.device_name.len());
            let name = String::from_utf16_lossy(&dd.device_name[..nul]);
            out.push(ProbedDisplayRate {
                name: Some(name),
                width: dm.dm_pels_width,
                height: dm.dm_pels_height,
                hz: dm.dm_display_frequency.clamp(15, 360),
            });
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn probe_os_monitor_refresh_rates() -> Vec<ProbedDisplayRate> {
    // Prefer KDE `kscreen-doctor -j` on Wayland; fallback to `xrandr --current` on X11/XWayland.
    if let Ok(output) = Command::new("kscreen-doctor").arg("-j").output()
        && output.status.success()
        && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&output.stdout)
        && let Some(outputs) = val.get("outputs").and_then(|v| v.as_array())
    {
        let mut out = Vec::new();
        for o in outputs {
            if !o.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false) {
                continue;
            }
            let name = o.get("name").and_then(|v| v.as_str()).map(str::to_owned);
            let cur_id = o.get("currentModeId").and_then(|v| v.as_str());
            if let (Some(cid), Some(modes)) = (cur_id, o.get("modes").and_then(|v| v.as_array()))
                && let Some(mode) = modes
                    .iter()
                    .find(|m| m.get("id").and_then(|v| v.as_str()) == Some(cid))
            {
                let w = mode
                    .get("size")
                    .and_then(|s| s.get("width"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as u32;
                let h = mode
                    .get("size")
                    .and_then(|s| s.get("height"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as u32;
                let rate = mode
                    .get("refreshRate")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0);
                if rate >= 15.0 {
                    out.push(ProbedDisplayRate {
                        name,
                        width: w,
                        height: h,
                        hz: (rate.round() as u32).clamp(15, 360),
                    });
                }
            }
        }
        if !out.is_empty() {
            return out;
        }
    }
    if let Ok(output) = Command::new("xrandr").arg("--current").output()
        && output.status.success()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        let mut out = Vec::new();
        let mut cur_name: Option<String> = None;
        for line in text.lines() {
            if !line.starts_with(' ') && !line.starts_with('\t') {
                let mut toks = line.split_whitespace();
                let name = toks.next();
                let state = toks.next();
                cur_name = if state == Some("connected") {
                    name.map(str::to_owned)
                } else {
                    None
                };
            } else if cur_name.is_some() && line.contains('*') {
                let mut toks = line.split_whitespace();
                let res = toks.next().unwrap_or("");
                let (w, h) = res
                    .split_once('x')
                    .and_then(|(ws, hs)| Some((ws.parse::<u32>().ok()?, hs.parse::<u32>().ok()?)))
                    .unwrap_or((0, 0));
                for tok in toks {
                    if tok.contains('*') {
                        let clean = tok.trim_end_matches(['*', '+']);
                        if let Ok(rate) = clean.parse::<f64>()
                            && rate >= 15.0
                        {
                            out.push(ProbedDisplayRate {
                                name: cur_name.clone(),
                                width: w,
                                height: h,
                                hz: (rate.round() as u32).clamp(15, 360),
                            });
                            break;
                        }
                    }
                }
            }
        }
        return out;
    }
    Vec::new()
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn probe_os_monitor_refresh_rates() -> Vec<ProbedDisplayRate> {
    Vec::new()
}

fn match_refresh_rate_hz(
    rates: &[ProbedDisplayRate],
    index: usize,
    raw_name: &str,
    width: u32,
    height: u32,
) -> Option<u32> {
    if rates.is_empty() {
        return None;
    }
    let lower = raw_name.to_ascii_lowercase();
    if let Some(r) = rates.iter().find(|r| {
        r.name.as_deref().is_some_and(|n| {
            n.eq_ignore_ascii_case(raw_name) || lower.contains(&n.to_ascii_lowercase())
        })
    }) {
        return Some(r.hz);
    }
    if let Some(r) = rates
        .iter()
        .find(|r| r.width == width && r.height == height)
    {
        return Some(r.hz);
    }
    rates.get(index).map(|r| r.hz)
}

pub fn enumerate_local_monitors(app: &tauri::AppHandle) -> Vec<LocalMonitorDto> {
    let Some(win) = app.get_webview_window("main") else {
        return Vec::new();
    };
    let Ok(monitors) = win.available_monitors() else {
        return Vec::new();
    };
    let probed_rates = probe_os_monitor_refresh_rates();
    let primary_key = win
        .primary_monitor()
        .ok()
        .flatten()
        .map(|m| (m.name().cloned(), m.position().x, m.position().y));
    let current_key = win
        .current_monitor()
        .ok()
        .flatten()
        .map(|m| (m.name().cloned(), m.position().x, m.position().y));

    monitors
        .into_iter()
        .enumerate()
        .map(|(index, m)| {
            let raw_name = m
                .name()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("Display {}", index + 1));
            let pos = *m.position();
            let size = *m.size();
            let key = (m.name().cloned(), pos.x, pos.y);
            let is_primary = primary_key.as_ref() == Some(&key);
            let is_current = current_key.as_ref() == Some(&key);
            let refresh_rate_hz =
                match_refresh_rate_hz(&probed_rates, index, &raw_name, size.width, size.height);
            LocalMonitorDto {
                id: format!("display:{index}:{raw_name}"),
                index,
                name: raw_name,
                width: size.width,
                height: size.height,
                refresh_rate_hz,
                x: pos.x,
                y: pos.y,
                scale_factor: m.scale_factor(),
                is_primary,
                is_current,
            }
        })
        .collect()
}

#[tauri::command]
pub fn get_client_settings() -> Result<ClientSettings, String> {
    let path = default_client_settings_path();
    ClientSettings::load_from_path(&path).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn save_client_settings(
    app: tauri::AppHandle,
    settings: ClientSettings,
) -> Result<ClientSettings, String> {
    let path = default_client_settings_path();
    let prev_display_mode = ClientSettings::load_from_path(&path)
        .ok()
        .map(|s| s.ui.gui_display_mode);
    settings.save_atomic(&path).map_err(|e| e.to_string())?;
    if prev_display_mode.as_deref() != Some(settings.ui.gui_display_mode.as_str()) {
        apply_window_display_mode(&app, &settings.ui.gui_display_mode);
    }
    Ok(settings)
}

#[tauri::command]
pub fn export_client_settings() -> Result<String, String> {
    let path = default_client_settings_path();
    let settings = ClientSettings::load_from_path(&path).map_err(|e| e.to_string())?;
    settings.export_json().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn import_client_settings(
    app: tauri::AppHandle,
    raw: String,
) -> Result<ClientSettings, String> {
    let parsed = ClientSettings::import_json(&raw).map_err(|e| e.to_string())?;
    let path = default_client_settings_path();
    parsed.save_atomic(&path).map_err(|e| e.to_string())?;
    apply_window_display_mode(&app, &parsed.ui.gui_display_mode);
    Ok(parsed)
}

#[tauri::command]
pub fn reset_client_settings(app: tauri::AppHandle) -> Result<ClientSettings, String> {
    let def = ClientSettings::default();
    let path = default_client_settings_path();
    def.save_atomic(&path).map_err(|e| e.to_string())?;
    apply_window_display_mode(&app, &def.ui.gui_display_mode);
    Ok(def)
}

#[tauri::command]
pub fn list_local_audio_devices() -> LocalAudioDevicesDto {
    let mut outputs = Vec::new();
    let mut inputs = Vec::new();
    #[cfg(target_os = "linux")]
    {
        let pactl_bin = if std::path::Path::new("/usr/bin/pactl").exists() {
            "/usr/bin/pactl"
        } else {
            "pactl"
        };
        if let Ok(out) = Command::new(pactl_bin)
            .args(["list", "short", "sinks"])
            .output()
            && out.status.success()
        {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                if let Some(name) = line.split('\t').nth(1)
                    && !name.trim().is_empty()
                {
                    outputs.push(name.trim().to_owned());
                }
            }
        }
        if let Ok(out) = Command::new(pactl_bin)
            .args(["list", "short", "sources"])
            .output()
            && out.status.success()
        {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                if let Some(name) = line.split('\t').nth(1) {
                    let trimmed = name.trim();
                    if !trimmed.is_empty() && !trimmed.ends_with(".monitor") {
                        inputs.push(trimmed.to_owned());
                    }
                }
            }
        }
    }
    LocalAudioDevicesDto { outputs, inputs }
}

#[tauri::command]
pub fn list_local_cameras() -> Vec<LocalCameraDto> {
    let mut list = Vec::new();
    #[cfg(target_os = "linux")]
    {
        if let Ok(entries) = std::fs::read_dir("/sys/class/video4linux") {
            let mut devs: Vec<(String, String)> = Vec::new();
            for entry in entries.flatten() {
                let dev_name = entry.file_name().to_string_lossy().into_owned();
                if !dev_name.starts_with("video") {
                    continue;
                }
                let friendly = std::fs::read_to_string(entry.path().join("name"))
                    .map(|s| s.trim().to_owned())
                    .unwrap_or_else(|_| dev_name.clone());
                devs.push((
                    format!("/dev/{dev_name}"),
                    format!("{friendly} (/dev/{dev_name})"),
                ));
            }
            devs.sort_by(|a, b| a.0.cmp(&b.0));
            for (id, name) in devs {
                list.push(LocalCameraDto {
                    id,
                    name,
                    synthetic: false,
                });
            }
        }
    }
    list.push(LocalCameraDto {
        id: "synthetic_test".to_owned(),
        name: "Synthetic Color-Bar Test Source (720p30 SMPTE)".to_owned(),
        synthetic: true,
    });
    list
}

#[tauri::command]
pub fn list_local_monitors(app: tauri::AppHandle) -> Vec<LocalMonitorDto> {
    enumerate_local_monitors(&app)
}

#[tauri::command]
pub fn check_macos_accessibility() -> MacosAccessibilityDto {
    MacosAccessibilityDto {
        supported: cfg!(target_os = "macos"),
        granted: prismlink_client_desktop::macos_key_grab::is_macos_accessibility_trusted(),
    }
}

#[tauri::command]
pub fn request_macos_accessibility() -> MacosAccessibilityDto {
    let granted =
        prismlink_client_desktop::macos_key_grab::request_macos_accessibility_permission();
    MacosAccessibilityDto {
        supported: cfg!(target_os = "macos"),
        granted,
    }
}

#[tauri::command]
pub fn reset_macos_accessibility() -> MacosAccessibilityDto {
    let granted =
        prismlink_client_desktop::macos_key_grab::reset_and_request_macos_accessibility_permission(
        );
    MacosAccessibilityDto {
        supported: cfg!(target_os = "macos"),
        granted,
    }
}
