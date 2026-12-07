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
    pub x: i32,
    pub y: i32,
    pub scale_factor: f64,
    pub is_primary: bool,
    pub is_current: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct MacosAccessibilityDto {
    pub supported: bool,
    pub granted: bool,
}

pub fn enumerate_local_monitors(app: &tauri::AppHandle) -> Vec<LocalMonitorDto> {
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
            LocalMonitorDto {
                id: format!("display:{index}:{raw_name}"),
                index,
                name: raw_name,
                width: size.width,
                height: size.height,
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
    settings.save_atomic(&path).map_err(|e| e.to_string())?;
    apply_window_display_mode(&app, &settings.ui.gui_display_mode);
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
