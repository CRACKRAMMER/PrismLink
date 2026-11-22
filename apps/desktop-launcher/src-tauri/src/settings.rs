use std::process::Command;

use prismlink_client_core::{ClientSettings, default_client_settings_path};
use serde::Serialize;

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

#[tauri::command]
pub fn get_client_settings() -> Result<ClientSettings, String> {
    let path = default_client_settings_path();
    ClientSettings::load_from_path(&path).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn save_client_settings(settings: ClientSettings) -> Result<ClientSettings, String> {
    let path = default_client_settings_path();
    settings.save_atomic(&path).map_err(|e| e.to_string())?;
    Ok(settings)
}

#[tauri::command]
pub fn export_client_settings() -> Result<String, String> {
    let path = default_client_settings_path();
    let settings = ClientSettings::load_from_path(&path).map_err(|e| e.to_string())?;
    settings.export_json().map_err(|e| e.to_string())
}

#[tauri::command]
pub fn import_client_settings(raw: String) -> Result<ClientSettings, String> {
    let parsed = ClientSettings::import_json(&raw).map_err(|e| e.to_string())?;
    let path = default_client_settings_path();
    parsed.save_atomic(&path).map_err(|e| e.to_string())?;
    Ok(parsed)
}

#[tauri::command]
pub fn reset_client_settings() -> Result<ClientSettings, String> {
    let def = ClientSettings::default();
    let path = default_client_settings_path();
    def.save_atomic(&path).map_err(|e| e.to_string())?;
    Ok(def)
}

#[tauri::command]
pub fn list_local_audio_devices() -> LocalAudioDevicesDto {
    let mut outputs = Vec::new();
    let mut inputs = Vec::new();
    #[cfg(target_os = "linux")]
    {
        if let Ok(out) = Command::new("pactl")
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
        if let Ok(out) = Command::new("pactl")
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
