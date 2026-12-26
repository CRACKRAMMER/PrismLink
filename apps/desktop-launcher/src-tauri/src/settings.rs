#[cfg(any(target_os = "linux", target_os = "macos"))]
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
    let probed_rates = probe_os_monitor_refresh_rates();
    enumerate_local_monitors_with_rates(app, &probed_rates)
}

fn enumerate_local_monitors_with_rates(
    app: &tauri::AppHandle,
    probed_rates: &[ProbedDisplayRate],
) -> Vec<LocalMonitorDto> {
    let Some(win) = app.get_webview_window("main") else {
        return Vec::new();
    };
    let Ok(monitors) = win.available_monitors() else {
        return Vec::new();
    };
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
                match_refresh_rate_hz(probed_rates, index, &raw_name, size.width, size.height);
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

#[cfg(target_os = "windows")]
fn enumerate_windows_audio_devices() -> (Vec<String>, Vec<String>) {
    use windows::Win32::Foundation::PROPERTYKEY;
    use windows::Win32::Media::Audio::{
        DEVICE_STATE_ACTIVE, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, eCapture, eRender,
    };
    use windows::Win32::System::Com::StructuredStorage::{
        PROPVARIANT, PropVariantClear, PropVariantToStringAlloc,
    };
    use windows::Win32::System::Com::{
        CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
        CoUninitialize, STGM_READ,
    };
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::core::GUID;

    const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
        pid: 14,
    };

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    unsafe fn friendly_name(dev: &IMMDevice) -> Option<String> {
        let store: IPropertyStore = unsafe { dev.OpenPropertyStore(STGM_READ) }.ok()?;
        let mut pv: PROPVARIANT = unsafe { store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME) }.ok()?;
        let name = unsafe { PropVariantToStringAlloc(&pv) }
            .ok()
            .and_then(|pwstr| {
                let s = unsafe { pwstr.to_string() }.ok();
                unsafe { CoTaskMemFree(Some(pwstr.0.cast())) };
                s
            });
        let _ = unsafe { PropVariantClear(&mut pv) };
        name.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
    }

    let mut outputs = Vec::new();
    let mut inputs = Vec::new();
    unsafe {
        let _com = ComGuard(CoInitializeEx(None, COINIT_MULTITHREADED).is_ok());
        if let Ok(enumerator) =
            CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL)
        {
            for (flow, target) in [(eRender, &mut outputs), (eCapture, &mut inputs)] {
                if let Ok(col) = enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) {
                    let count = col.GetCount().unwrap_or(0);
                    for idx in 0..count {
                        if let Ok(dev) = col.Item(idx)
                            && let Some(label) = friendly_name(&dev)
                            && !target.contains(&label)
                        {
                            target.push(label);
                        }
                    }
                }
            }
        }
    }
    (outputs, inputs)
}

#[cfg(target_os = "macos")]
fn enumerate_macos_audio_devices() -> (Vec<String>, Vec<String>) {
    use std::ffi::{CStr, c_char, c_void};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct AudioObjectPropertyAddress {
        selector: u32,
        scope: u32,
        element: u32,
    }

    const K_AUDIO_OBJECT_SYSTEM_OBJECT: u32 = 1;
    const K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL: u32 = u32::from_be_bytes(*b"glob");
    const K_AUDIO_OBJECT_PROPERTY_SCOPE_INPUT: u32 = u32::from_be_bytes(*b"inpt");
    const K_AUDIO_OBJECT_PROPERTY_SCOPE_OUTPUT: u32 = u32::from_be_bytes(*b"outp");
    const K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN: u32 = 0;
    const K_AUDIO_HARDWARE_PROPERTY_DEVICES: u32 = u32::from_be_bytes(*b"dev#");
    const K_AUDIO_DEVICE_PROPERTY_STREAMS: u32 = u32::from_be_bytes(*b"stm#");
    const K_AUDIO_OBJECT_PROPERTY_NAME: u32 = u32::from_be_bytes(*b"lnam");
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreAudio", kind = "framework")]
    unsafe extern "C" {
        fn AudioObjectGetPropertyDataSize(
            object_id: u32,
            address: *const AudioObjectPropertyAddress,
            qualifier_data_size: u32,
            qualifier_data: *const c_void,
            out_data_size: *mut u32,
        ) -> i32;
        fn AudioObjectGetPropertyData(
            object_id: u32,
            address: *const AudioObjectPropertyAddress,
            qualifier_data_size: u32,
            qualifier_data: *const c_void,
            io_data_size: *mut u32,
            out_data: *mut c_void,
        ) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringGetCString(
            the_string: *const c_void,
            buffer: *mut c_char,
            buffer_size: isize,
            encoding: u32,
        ) -> u8;
        fn CFRelease(cf: *const c_void);
    }

    let mut outputs = Vec::new();
    let mut inputs = Vec::new();

    let list_addr = AudioObjectPropertyAddress {
        selector: K_AUDIO_HARDWARE_PROPERTY_DEVICES,
        scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
        element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
    };
    let mut byte_size = 0u32;
    if unsafe {
        AudioObjectGetPropertyDataSize(
            K_AUDIO_OBJECT_SYSTEM_OBJECT,
            &list_addr,
            0,
            std::ptr::null(),
            &mut byte_size,
        )
    } != 0
        || byte_size == 0
    {
        return (outputs, inputs);
    }
    let count = (byte_size as usize) / std::mem::size_of::<u32>();
    let mut dev_ids = vec![0u32; count];
    if unsafe {
        AudioObjectGetPropertyData(
            K_AUDIO_OBJECT_SYSTEM_OBJECT,
            &list_addr,
            0,
            std::ptr::null(),
            &mut byte_size,
            dev_ids.as_mut_ptr().cast(),
        )
    } != 0
    {
        return (outputs, inputs);
    }

    for dev_id in dev_ids {
        let name_addr = AudioObjectPropertyAddress {
            selector: K_AUDIO_OBJECT_PROPERTY_NAME,
            scope: K_AUDIO_OBJECT_PROPERTY_SCOPE_GLOBAL,
            element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
        };
        let mut cf_name: *const c_void = std::ptr::null();
        let mut name_size = std::mem::size_of::<*const c_void>() as u32;
        if unsafe {
            AudioObjectGetPropertyData(
                dev_id,
                &name_addr,
                0,
                std::ptr::null(),
                &mut name_size,
                (&mut cf_name as *mut *const c_void).cast(),
            )
        } != 0
            || cf_name.is_null()
        {
            continue;
        }
        let mut buf = [0 as c_char; 512];
        let ok = unsafe {
            CFStringGetCString(
                cf_name,
                buf.as_mut_ptr(),
                buf.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
            )
        } != 0;
        unsafe { CFRelease(cf_name) };
        if !ok {
            continue;
        }
        let label = unsafe { CStr::from_ptr(buf.as_ptr()) }
            .to_string_lossy()
            .trim()
            .to_owned();
        if label.is_empty() {
            continue;
        }

        for (scope, target) in [
            (K_AUDIO_OBJECT_PROPERTY_SCOPE_OUTPUT, &mut outputs),
            (K_AUDIO_OBJECT_PROPERTY_SCOPE_INPUT, &mut inputs),
        ] {
            let stream_addr = AudioObjectPropertyAddress {
                selector: K_AUDIO_DEVICE_PROPERTY_STREAMS,
                scope,
                element: K_AUDIO_OBJECT_PROPERTY_ELEMENT_MAIN,
            };
            let mut stream_bytes = 0u32;
            if unsafe {
                AudioObjectGetPropertyDataSize(
                    dev_id,
                    &stream_addr,
                    0,
                    std::ptr::null(),
                    &mut stream_bytes,
                )
            } == 0
                && stream_bytes > 0
                && !target.contains(&label)
            {
                target.push(label.clone());
            }
        }
    }
    (outputs, inputs)
}

#[cfg(target_os = "windows")]
fn enumerate_windows_cameras() -> Vec<LocalCameraDto> {
    use windows::Win32::Media::MediaFoundation::{
        IMFActivate, IMFAttributes, MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
        MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
        MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, MF_VERSION, MFCreateAttributes,
        MFEnumDeviceSources, MFSTARTUP_NOSOCKET, MFShutdown, MFStartup,
    };
    use windows::Win32::System::Com::{
        COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
    };
    use windows::core::PWSTR;

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    struct MfGuard(bool);
    impl Drop for MfGuard {
        fn drop(&mut self) {
            if self.0 {
                let _ = unsafe { MFShutdown() };
            }
        }
    }

    let mut out = Vec::new();
    unsafe {
        let _com = ComGuard(CoInitializeEx(None, COINIT_MULTITHREADED).is_ok());
        if MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).is_err() {
            return out;
        }
        let _mf = MfGuard(true);
        let mut attrs: Option<IMFAttributes> = None;
        if MFCreateAttributes(&mut attrs, 1).is_err() {
            return out;
        }
        let Some(attrs) = attrs else {
            return out;
        };
        if attrs
            .SetGUID(
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
                &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID,
            )
            .is_err()
        {
            return out;
        }
        let mut sources_ptr: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        if MFEnumDeviceSources(&attrs, &mut sources_ptr, &mut count).is_err()
            || sources_ptr.is_null()
        {
            return out;
        }
        let slice = std::slice::from_raw_parts_mut(sources_ptr, count as usize);
        for (idx, slot) in slice.iter_mut().enumerate() {
            if let Some(dev) = slot.take() {
                let mut name_ptr = PWSTR::null();
                let mut name_len = 0u32;
                let friendly = if dev
                    .GetAllocatedString(
                        &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME,
                        &mut name_ptr,
                        &mut name_len,
                    )
                    .is_ok()
                    && !name_ptr.is_null()
                {
                    let s = name_ptr.to_string().unwrap_or_default().trim().to_owned();
                    CoTaskMemFree(Some(name_ptr.0.cast()));
                    s
                } else {
                    format!("Camera {}", idx + 1)
                };

                let mut link_ptr = PWSTR::null();
                let mut link_len = 0u32;
                let id = if dev
                    .GetAllocatedString(
                        &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
                        &mut link_ptr,
                        &mut link_len,
                    )
                    .is_ok()
                    && !link_ptr.is_null()
                {
                    let s = link_ptr.to_string().unwrap_or_default().trim().to_owned();
                    CoTaskMemFree(Some(link_ptr.0.cast()));
                    s
                } else {
                    format!("mf:video:{idx}")
                };

                if !friendly.is_empty() {
                    out.push(LocalCameraDto {
                        id,
                        name: friendly,
                        synthetic: false,
                    });
                }
            }
        }
        CoTaskMemFree(Some(sources_ptr.cast()));
    }
    out
}

#[cfg(target_os = "macos")]
fn enumerate_macos_cameras() -> Vec<LocalCameraDto> {
    let mut out = Vec::new();
    let profiler = if std::path::Path::new("/usr/sbin/system_profiler").exists() {
        "/usr/sbin/system_profiler"
    } else {
        "system_profiler"
    };
    if let Ok(output) = Command::new(profiler)
        .args(["SPCameraDataType", "-json"])
        .output()
        && output.status.success()
        && let Ok(val) = serde_json::from_slice::<serde_json::Value>(&output.stdout)
        && let Some(items) = val.get("SPCameraDataType").and_then(|v| v.as_array())
    {
        for (idx, item) in items.iter().enumerate() {
            let name = item
                .get("_name")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("macOS Camera");
            let id = item
                .get("spcamera_unique-id")
                .or_else(|| item.get("_spcamera_unique-id"))
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| format!("avf:camera:{idx}"));
            out.push(LocalCameraDto {
                id,
                name: name.to_owned(),
                synthetic: false,
            });
        }
    }
    out
}

fn list_local_audio_devices_sync() -> LocalAudioDevicesDto {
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
    #[cfg(target_os = "windows")]
    {
        let (win_out, win_in) = enumerate_windows_audio_devices();
        outputs.extend(win_out);
        inputs.extend(win_in);
    }
    #[cfg(target_os = "macos")]
    {
        let (mac_out, mac_in) = enumerate_macos_audio_devices();
        outputs.extend(mac_out);
        inputs.extend(mac_in);
    }
    LocalAudioDevicesDto { outputs, inputs }
}

#[tauri::command]
pub async fn list_local_audio_devices() -> LocalAudioDevicesDto {
    tokio::task::spawn_blocking(list_local_audio_devices_sync)
        .await
        .unwrap_or(LocalAudioDevicesDto {
            outputs: Vec::new(),
            inputs: Vec::new(),
        })
}

fn list_local_cameras_sync() -> Vec<LocalCameraDto> {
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
    #[cfg(target_os = "windows")]
    {
        list.extend(enumerate_windows_cameras());
    }
    #[cfg(target_os = "macos")]
    {
        list.extend(enumerate_macos_cameras());
    }
    list.push(LocalCameraDto {
        id: "synthetic_test".to_owned(),
        name: "Synthetic Color-Bar Test Source (720p30 SMPTE)".to_owned(),
        synthetic: true,
    });
    list
}

#[tauri::command]
pub async fn list_local_cameras() -> Vec<LocalCameraDto> {
    tokio::task::spawn_blocking(list_local_cameras_sync)
        .await
        .unwrap_or_default()
}

#[tauri::command]
pub async fn list_local_monitors(app: tauri::AppHandle) -> Vec<LocalMonitorDto> {
    let probed_rates = tokio::task::spawn_blocking(probe_os_monitor_refresh_rates)
        .await
        .unwrap_or_default();
    enumerate_local_monitors_with_rates(&app, &probed_rates)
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
