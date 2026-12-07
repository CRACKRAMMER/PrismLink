use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use prismlink_client_core::{ClientSettings, default_client_settings_path};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use tracing::{info, warn};

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchSessionParams {
    #[serde(default)]
    pub session_id: Option<String>,
    pub target: String,
    #[serde(default)]
    pub candidate_addrs: Vec<String>,
    pub udp_port: u16,
    pub host_id: Option<String>,
    pub host_name: Option<String>,
    pub preset: String,
    pub pin: Option<String>,
    #[serde(default)]
    pub unattended_password: Option<String>,
    #[serde(default)]
    pub app_id: Option<String>,
    pub theme: String,
    pub locale: String,
    pub hud_mode: String,
    #[serde(default)]
    pub keep_launcher_open: bool,
    #[serde(default)]
    pub settings: Option<ClientSettings>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LauncherActiveSessionInfo {
    pub session_id: String,
    pub host_name: String,
    pub target: String,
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
        unattended_password: Option<&'a str>,
        app_id: Option<&'a str>,
        theme: &'a str,
        locale: &'a str,
        hud_mode: &'a str,
        settings: Option<&'a ClientSettings>,
    },
    SubmitPin {
        pin: &'a str,
    },
    SubmitUnattendedPassword {
        password: &'a str,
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
    host_name: String,
    target: String,
    child: Child,
    stdin: ChildStdin,
}

/// Concurrent multi-session native client manager keyed by unique `session_id` (fixes R2-M2 PID race
/// and enables simultaneous connections to multiple Hosts from Desktop Launcher).
#[derive(Default)]
pub struct SessionIpcState {
    sessions: Arc<Mutex<HashMap<String, ActiveChild>>>,
    last_session_id: Arc<Mutex<Option<String>>>,
    next_seq: AtomicU64,
}

impl SessionIpcState {
    fn resolve_target_id(&self, session_id: Option<&str>) -> Option<String> {
        if let Some(id) = session_id
            && !id.trim().is_empty()
        {
            return Some(id.to_owned());
        }
        self.last_session_id.lock().unwrap().clone()
    }

    fn write_cmd(&self, session_id: Option<&str>, cmd: &WireIpcCommand<'_>) -> Result<(), String> {
        let target_id = self
            .resolve_target_id(session_id)
            .ok_or_else(|| "No active native client session".to_owned())?;
        let mut guard = self.sessions.lock().unwrap();
        let active = guard
            .get_mut(&target_id)
            .ok_or_else(|| format!("Active native client session '{target_id}' not found"))?;
        let line = serde_json::to_string(cmd).map_err(|e| e.to_string())?;
        writeln!(active.stdin, "{line}").map_err(|e| e.to_string())?;
        active.stdin.flush().map_err(|e| e.to_string())
    }

    pub fn kill_session(&self, session_id: Option<&str>) {
        let Some(target_id) = self.resolve_target_id(session_id) else {
            return;
        };
        let removed = self.sessions.lock().unwrap().remove(&target_id);
        if let Some(mut active) = removed {
            if let Ok(line) = serde_json::to_string(&WireIpcCommand::Disconnect) {
                let _ = writeln!(active.stdin, "{line}");
                let _ = active.stdin.flush();
            }
            let _ = active.child.kill();
            let _ = active.child.wait();
        }
        let mut last = self.last_session_id.lock().unwrap();
        if last.as_deref() == Some(target_id.as_str()) {
            *last = self.sessions.lock().unwrap().keys().next().cloned();
        }
    }

    pub fn kill_all(&self) {
        let drained: Vec<ActiveChild> = {
            let mut guard = self.sessions.lock().unwrap();
            guard.drain().map(|(_, v)| v).collect()
        };
        *self.last_session_id.lock().unwrap() = None;
        for mut active in drained {
            if let Ok(line) = serde_json::to_string(&WireIpcCommand::Disconnect) {
                let _ = writeln!(active.stdin, "{line}");
                let _ = active.stdin.flush();
            }
            let _ = active.child.kill();
            let _ = active.child.wait();
        }
    }

    pub fn list_active(&self) -> Vec<LauncherActiveSessionInfo> {
        self.sessions
            .lock()
            .unwrap()
            .iter()
            .map(|(sid, c)| LauncherActiveSessionInfo {
                session_id: sid.clone(),
                host_name: c.host_name.clone(),
                target: c.target.clone(),
            })
            .collect()
    }
}

/// Resolve the streaming child command `(executable, pre_args)`:
/// 1. `PRISMLINK_STREAM_BIN` or legacy `PRISMLINK_CLIENT_BIN` override (developer testing)
/// 2. Unified single-binary self-re-exec: `current_exe() stream`
/// 3. `PATH` fallback (`prismlink stream`)
pub fn resolve_stream_command() -> (PathBuf, Vec<&'static str>) {
    if let Ok(env_path) =
        std::env::var("PRISMLINK_STREAM_BIN").or_else(|_| std::env::var("PRISMLINK_CLIENT_BIN"))
    {
        let trimmed = env_path.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            let is_legacy = p
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|n| n.to_ascii_lowercase().contains("prismlink-client"));
            return if is_legacy {
                (p, Vec::new())
            } else {
                (p, vec!["stream"])
            };
        }
    }

    if let Ok(exe) = std::env::current_exe() {
        return (exe, vec!["stream"]);
    }

    let bin_name = if cfg!(target_os = "windows") {
        "prismlink.exe"
    } else {
        "prismlink"
    };
    (PathBuf::from(bin_name), vec!["stream"])
}

#[tauri::command]
pub fn start_session(
    app: AppHandle,
    state: State<'_, SessionIpcState>,
    params: LaunchSessionParams,
) -> Result<String, String> {
    let seq = state.next_seq.fetch_add(1, Ordering::Relaxed) + 1;
    let session_id = params
        .session_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("sess-{seq}"));

    let (bin_path, pre_args) = resolve_stream_command();
    info!(
        session_id = %session_id,
        stream_bin = %bin_path.display(),
        target = %params.target,
        "Spawning isolated native prismlink stream --session-ipc"
    );

    let base_settings = params.settings.clone().unwrap_or_else(|| {
        ClientSettings::load_from_path(&default_client_settings_path()).unwrap_or_default()
    });
    let mut resolved_settings = base_settings.resolved_for_host(params.host_id.as_deref());
    // When target_display is unset ("auto"), follow the monitor currently hosting the Launcher window
    // so multi-monitor users get stream windows on the exact screen they clicked Connect from.
    let target_is_auto = resolved_settings
        .video
        .target_display
        .as_deref()
        .map(str::trim)
        .is_none_or(|s| s.is_empty() || s.eq_ignore_ascii_case("auto"));
    if target_is_auto
        && let Some(cur) = crate::settings::enumerate_local_monitors(&app)
            .into_iter()
            .find(|m| m.is_current)
    {
        resolved_settings.video.target_display = Some(cur.id);
    }

    let mut cmd = Command::new(&bin_path);
    cmd.args(&pre_args).arg("--session-ipc");
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .map_err(|e| format!("stream_bin_spawn_failed ({}): {e}", bin_path.display()))?;

    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| "failed to open prismlink stream stdin".to_owned())?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "failed to open prismlink stream stdout".to_owned())?;

    // Send Connect command over stdin JSON-Lines (PIN & password never appear in CLI args!)
    let connect_cmd = WireIpcCommand::Connect {
        target: &params.target,
        candidate_addrs: &params.candidate_addrs,
        udp_port: params.udp_port,
        host_id: params.host_id.as_deref(),
        host_name: params.host_name.as_deref(),
        preset: &params.preset,
        pin: params.pin.as_deref(),
        unattended_password: params.unattended_password.as_deref(),
        app_id: params.app_id.as_deref(),
        theme: &params.theme,
        locale: &params.locale,
        hud_mode: &params.hud_mode,
        settings: Some(&resolved_settings),
    };
    let line = serde_json::to_string(&connect_cmd).map_err(|e| e.to_string())?;
    writeln!(stdin, "{line}").map_err(|e| e.to_string())?;
    stdin.flush().map_err(|e| e.to_string())?;

    let host_label = params
        .host_name
        .clone()
        .unwrap_or_else(|| params.target.clone());
    state.sessions.lock().unwrap().insert(
        session_id.clone(),
        ActiveChild {
            host_name: host_label,
            target: params.target.clone(),
            child,
            stdin,
        },
    );
    *state.last_session_id.lock().unwrap() = Some(session_id.clone());

    let sessions_arc = state.sessions.clone();
    let last_id_arc = state.last_session_id.clone();
    let sid_reader = session_id.clone();
    let keep_open = params.keep_launcher_open;

    std::thread::Builder::new()
        .name(format!("prismlink-ipc-{sid_reader}"))
        .spawn(move || {
            let reader = BufReader::new(stdout);
            for line_res in reader.lines() {
                let Ok(line) = line_res else { break };
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                match serde_json::from_str::<serde_json::Value>(trimmed) {
                    Ok(mut val) => {
                        if let Some(obj) = val.as_object_mut() {
                            obj.insert(
                                "session_id".to_owned(),
                                serde_json::Value::String(sid_reader.clone()),
                            );
                        }
                        let ev_type = val.get("ev").and_then(|v| v.as_str()).unwrap_or("");
                        if ev_type == "handshake_accepted"
                            && !keep_open
                            && sessions_arc.lock().unwrap().len() <= 1
                            && let Some(win) = app.get_webview_window("main")
                        {
                            let _ = win.hide();
                        } else if ev_type == "disconnected"
                            && sessions_arc.lock().unwrap().len() <= 1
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

            // Reap ONLY this exact session_id entry so concurrent/newer sessions are never touched (R2-M2).
            let remaining = {
                let mut guard = sessions_arc.lock().unwrap();
                if let Some(mut active) = guard.remove(&sid_reader) {
                    let _ = active.child.wait();
                }
                let mut last = last_id_arc.lock().unwrap();
                if last.as_deref() == Some(sid_reader.as_str()) {
                    *last = guard.keys().next().cloned();
                }
                guard.len()
            };
            if remaining == 0
                && let Some(win) = app.get_webview_window("main")
            {
                let _ = win.show();
                let _ = win.unminimize();
                let _ = win.set_focus();
            }
            let _ = app.emit(
                "prismlink://session-event",
                serde_json::json!({
                    "ev": "disconnected",
                    "session_id": sid_reader,
                    "reason": "process_exited",
                }),
            );
        })
        .map_err(|e| e.to_string())?;

    Ok(session_id)
}

#[tauri::command]
pub fn list_active_sessions(state: State<'_, SessionIpcState>) -> Vec<LauncherActiveSessionInfo> {
    state.list_active()
}

#[tauri::command]
pub fn submit_session_pin(
    state: State<'_, SessionIpcState>,
    pin: String,
    session_id: Option<String>,
) -> Result<(), String> {
    state.write_cmd(
        session_id.as_deref(),
        &WireIpcCommand::SubmitPin { pin: &pin },
    )
}

#[tauri::command]
pub fn submit_session_password(
    state: State<'_, SessionIpcState>,
    password: String,
    session_id: Option<String>,
) -> Result<(), String> {
    state.write_cmd(
        session_id.as_deref(),
        &WireIpcCommand::SubmitUnattendedPassword {
            password: &password,
        },
    )
}

#[tauri::command]
pub fn send_session_file(
    state: State<'_, SessionIpcState>,
    path: String,
    session_id: Option<String>,
) -> Result<(), String> {
    state.write_cmd(
        session_id.as_deref(),
        &WireIpcCommand::SendFile { path: &path },
    )
}

#[tauri::command]
pub fn cancel_session_file(
    state: State<'_, SessionIpcState>,
    transfer_id: u64,
    session_id: Option<String>,
) -> Result<(), String> {
    state.write_cmd(
        session_id.as_deref(),
        &WireIpcCommand::CancelFile { transfer_id },
    )
}

#[tauri::command]
pub fn toggle_session_camera(
    state: State<'_, SessionIpcState>,
    enabled: bool,
    session_id: Option<String>,
) -> Result<(), String> {
    state.write_cmd(
        session_id.as_deref(),
        &WireIpcCommand::ToggleCamera { enabled },
    )
}

#[tauri::command]
pub fn cancel_session(
    state: State<'_, SessionIpcState>,
    session_id: Option<String>,
) -> Result<(), String> {
    let _ = state.write_cmd(session_id.as_deref(), &WireIpcCommand::Cancel);
    state.kill_session(session_id.as_deref());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_stream_command_uses_self_reexec_stream_subcommand() {
        let (exe, args) = resolve_stream_command();
        assert!(!exe.as_os_str().is_empty());
        assert_eq!(args, vec!["stream"]);
    }
}
