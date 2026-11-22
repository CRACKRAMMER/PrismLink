use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};

use prismlink_client_core::{ClientSettings, default_client_settings_path};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tracing::{info, warn};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchSessionParams {
    pub target: String,
    #[serde(default)]
    pub candidate_addrs: Vec<String>,
    pub udp_port: u16,
    pub host_id: Option<String>,
    pub host_name: Option<String>,
    pub preset: String,
    pub pin: Option<String>,
    pub theme: String,
    pub locale: String,
    pub hud_mode: String,
    #[serde(default)]
    pub settings: Option<ClientSettings>,
}

#[derive(Debug, Serialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum WireIpcCommand<'a> {
    Connect {
        target: &'a str,
        candidate_addrs: &'a [String],
        udp_port: u16,
        host_id: Option<&'a str>,
        host_name: Option<&'a str>,
        preset: &'a str,
        pin: Option<&'a str>,
        theme: &'a str,
        locale: &'a str,
        hud_mode: &'a str,
        settings: Option<&'a ClientSettings>,
    },
    SubmitPin {
        pin: &'a str,
    },
    SendFile {
        path: &'a str,
    },
    CancelFile {
        transfer_id: u64,
    },
    ToggleCamera {
        enabled: bool,
    },
    Cancel,
    Disconnect,
}

struct ActiveChild {
    child: Child,
    stdin: ChildStdin,
}

#[derive(Default)]
pub struct SessionIpcState {
    active: Arc<Mutex<Option<ActiveChild>>>,
}

impl SessionIpcState {
    fn write_cmd(&self, cmd: &WireIpcCommand<'_>) -> Result<(), String> {
        let mut guard = self.active.lock().unwrap();
        let Some(active) = guard.as_mut() else {
            return Err("No active native client session".into());
        };
        let line = serde_json::to_string(cmd).map_err(|e| e.to_string())?;
        writeln!(active.stdin, "{line}").map_err(|e| e.to_string())?;
        active.stdin.flush().map_err(|e| e.to_string())
    }

    pub fn kill_active(&self) {
        let mut guard = self.active.lock().unwrap();
        if let Some(mut active) = guard.take() {
            if let Ok(line) = serde_json::to_string(&WireIpcCommand::Disconnect) {
                let _ = writeln!(active.stdin, "{line}");
                let _ = active.stdin.flush();
            }
            let _ = active.child.kill();
            let _ = active.child.wait();
        }
    }
}

fn resolve_workspace_binary_from_dir(
    start_dir: &std::path::Path,
    bin_name: &str,
) -> Option<PathBuf> {
    let sibling = start_dir.join(bin_name);
    if sibling.is_file() {
        return Some(sibling);
    }
    // Workspace dev layout: `<repo>/apps/desktop-launcher/src-tauri/target/release/prismlink-launcher`
    // is 6 levels below `<repo>/`, so walk up to 8 ancestors to find `<repo>/target/{release,debug}/`.
    for anc in start_dir.ancestors().take(8) {
        let rel = anc.join("target").join("release").join(bin_name);
        if rel.is_file() {
            return Some(rel);
        }
        let dbg = anc.join("target").join("debug").join(bin_name);
        if dbg.is_file() {
            return Some(dbg);
        }
    }
    None
}

/// Resolve `prismlink-client` binary in strict priority order:
/// 1. `PRISMLINK_CLIENT_BIN` environment variable
/// 2. Sibling binary next to the current launcher executable (or workspace `target/{release,debug}`)
/// 3. Current working directory `target/{release,debug}` (dev convenience)
/// 4. `PATH` lookup (`prismlink-client` / `prismlink-client.exe`)
pub fn resolve_client_binary() -> PathBuf {
    if let Ok(env_path) = std::env::var("PRISMLINK_CLIENT_BIN") {
        let trimmed = env_path.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }

    let bin_name = if cfg!(target_os = "windows") {
        "prismlink-client.exe"
    } else {
        "prismlink-client"
    };

    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
        && let Some(found) = resolve_workspace_binary_from_dir(dir, bin_name)
    {
        return found;
    }

    if let Ok(cwd) = std::env::current_dir()
        && let Some(found) = resolve_workspace_binary_from_dir(&cwd, bin_name)
    {
        return found;
    }

    PathBuf::from(bin_name)
}

#[tauri::command]
pub fn start_session(
    app: AppHandle,
    state: State<'_, SessionIpcState>,
    params: LaunchSessionParams,
) -> Result<(), String> {
    state.kill_active();

    let bin_path = resolve_client_binary();
    info!(client_bin = %bin_path.display(), target = %params.target, "Spawning native prismlink-client --session-ipc");

    // Resolve full persisted ClientSettings + per-Host overrides if available
    let base_settings = params.settings.clone().unwrap_or_else(|| {
        ClientSettings::load_from_path(&default_client_settings_path()).unwrap_or_default()
    });
    let resolved_settings = base_settings.resolved_for_host(params.host_id.as_deref());

    let mut child = Command::new(&bin_path)
        .arg("--session-ipc")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("client_bin_spawn_failed ({}): {e}", bin_path.display()))?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "failed to open prismlink-client stdin".to_owned())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "failed to open prismlink-client stdout".to_owned())?;

    // Send Connect command over stdin JSON-Lines (PIN never appears in CLI args / process table!)
    let connect_cmd = WireIpcCommand::Connect {
        target: &params.target,
        candidate_addrs: &params.candidate_addrs,
        udp_port: params.udp_port,
        host_id: params.host_id.as_deref(),
        host_name: params.host_name.as_deref(),
        preset: &params.preset,
        pin: params.pin.as_deref(),
        theme: &params.theme,
        locale: &params.locale,
        hud_mode: &params.hud_mode,
        settings: Some(&resolved_settings),
    };
    let line = serde_json::to_string(&connect_cmd).map_err(|e| e.to_string())?;
    writeln!(stdin, "{line}").map_err(|e| e.to_string())?;
    stdin.flush().map_err(|e| e.to_string())?;

    *state.active.lock().unwrap() = Some(ActiveChild { child, stdin });

    let active_arc = state.active.clone();
    std::thread::Builder::new()
        .name("prismlink-launcher-ipc-reader".into())
        .spawn(move || {
            let reader = BufReader::new(stdout);
            for line_res in reader.lines() {
                let Ok(line) = line_res else { break };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                match serde_json::from_str::<serde_json::Value>(trimmed) {
                    Ok(val) => {
                        let ev_type = val.get("ev").and_then(|v| v.as_str()).unwrap_or("");
                        if ev_type == "handshake_accepted" {
                            // Wayland-safe transition: hide/minimize launcher immediately once handshake succeeds
                            // so native SDL3/wgpu stream window maps cleanly to the foreground.
                            if let Some(win) = app.get_webview_window("main") {
                                let _ = win.hide();
                            }
                        } else if ev_type == "disconnected"
                            && let Some(win) = app.get_webview_window("main")
                        {
                            let _ = win.show();
                            let _ = win.unminimize();
                            let _ = win.set_focus();
                        }
                        let _ = app.emit("prismlink://session-event", val);
                    }
                    Err(e) => {
                        warn!(error = %e, raw = %trimmed, "Non-JSON line on prismlink-client stdout");
                    }
                }
            }

            // Reap child & restore Launcher window on process exit
            if let Some(mut active) = active_arc.lock().unwrap().take() {
                let _ = active.child.wait();
            }
            if let Some(win) = app.get_webview_window("main") {
                let _ = win.show();
                let _ = win.unminimize();
                let _ = win.set_focus();
            }
            let _ = app.emit(
                "prismlink://session-event",
                serde_json::json!({ "ev": "disconnected", "reason": "process_exited" }),
            );
        })
        .map_err(|e| e.to_string())?;

    Ok(())
}

#[tauri::command]
pub fn submit_session_pin(state: State<'_, SessionIpcState>, pin: String) -> Result<(), String> {
    state.write_cmd(&WireIpcCommand::SubmitPin { pin: &pin })
}

#[tauri::command]
pub fn send_session_file(state: State<'_, SessionIpcState>, path: String) -> Result<(), String> {
    state.write_cmd(&WireIpcCommand::SendFile { path: &path })
}

#[tauri::command]
pub fn cancel_session_file(
    state: State<'_, SessionIpcState>,
    transfer_id: u64,
) -> Result<(), String> {
    state.write_cmd(&WireIpcCommand::CancelFile { transfer_id })
}

#[tauri::command]
pub fn toggle_session_camera(
    state: State<'_, SessionIpcState>,
    enabled: bool,
) -> Result<(), String> {
    state.write_cmd(&WireIpcCommand::ToggleCamera { enabled })
}

#[tauri::command]
pub fn cancel_session(state: State<'_, SessionIpcState>) -> Result<(), String> {
    let _ = state.write_cmd(&WireIpcCommand::Cancel);
    state.kill_active();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_workspace_binary_finds_root_target_from_nested_tauri_release_dir() {
        let root =
            std::env::temp_dir().join(format!("prismlink-resolve-bin-test-{}", std::process::id()));
        let nested_launcher_dir = root
            .join("apps")
            .join("desktop-launcher")
            .join("src-tauri")
            .join("target")
            .join("release");
        let root_target_release = root.join("target").join("release");
        std::fs::create_dir_all(&nested_launcher_dir).unwrap();
        std::fs::create_dir_all(&root_target_release).unwrap();
        let fake_client = root_target_release.join("prismlink-client");
        std::fs::write(&fake_client, b"#!/bin/sh\n").unwrap();

        let found = resolve_workspace_binary_from_dir(&nested_launcher_dir, "prismlink-client");
        assert_eq!(found.as_deref(), Some(fake_client.as_path()));

        let _ = std::fs::remove_dir_all(&root);
    }
}
