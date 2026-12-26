use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use prismlink_client_core::{
    ClientSettings, FpsMode, ResolutionMode, default_client_settings_path,
};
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
    #[serde(default)]
    pub preferred_ip: Option<String>,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionLifecycleState {
    Connecting,
    Connected,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LauncherActiveSessionInfo {
    pub session_id: String,
    pub host_name: String,
    pub target: String,
    pub host_key: String,
    pub state: SessionLifecycleState,
}

#[derive(Debug, Serialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
enum WireIpcCommand<'a> {
    Connect {
        target: &'a str,
        candidate_addrs: &'a [String],
        preferred_ip: Option<&'a str>,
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
    FocusWindow,
    Cancel,
    Disconnect,
}

struct ActiveChild {
    host_key: String,
    host_name: String,
    target: String,
    state: SessionLifecycleState,
    child: Child,
    stdin: ChildStdin,
}

#[derive(Default)]
struct SessionRegistry {
    sessions: HashMap<String, ActiveChild>,
    /// Canonical host keys currently mid-spawn (between reservation and insertion into `sessions`).
    pending_host_keys: HashSet<String>,
    /// Session IDs currently mid-spawn so duplicate caller-supplied IDs are rejected atomically.
    pending_session_ids: HashSet<String>,
    last_session_id: Option<String>,
}

/// Normalize a target host identity into a canonical deduplication key.
/// Prefers the stable Ed25519 `host_id` when present, falling back to normalized `target`.
pub(crate) fn canonical_host_key(host_id: Option<&str>, target: &str) -> String {
    if let Some(hid) = host_id.map(str::trim).filter(|s| !s.is_empty()) {
        return format!("id:{}", hid.to_ascii_lowercase());
    }
    format!("target:{}", target.trim().to_ascii_lowercase())
}

impl SessionRegistry {
    fn reserve_session(&mut self, host_key: &str, session_id: &str) -> Result<(), &'static str> {
        if self.pending_session_ids.contains(session_id) || self.sessions.contains_key(session_id) {
            return Err("session_id_already_exists");
        }
        if self.pending_host_keys.contains(host_key) {
            return Err("session_already_connecting");
        }
        if let Some(existing) = self.sessions.values().find(|s| s.host_key == host_key) {
            return Err(match existing.state {
                SessionLifecycleState::Connecting => "session_already_connecting",
                SessionLifecycleState::Connected => "session_already_active",
            });
        }
        self.pending_host_keys.insert(host_key.to_owned());
        self.pending_session_ids.insert(session_id.to_owned());
        Ok(())
    }

    fn remove_session(&mut self, sid: &str) -> (Option<ActiveChild>, usize) {
        let removed = self.sessions.remove(sid);
        if self.last_session_id.as_deref() == Some(sid) {
            self.last_session_id = self.sessions.keys().next().cloned();
        }
        (removed, self.sessions.len())
    }
}

struct PendingHostGuard {
    registry: Arc<Mutex<SessionRegistry>>,
    host_key: String,
    session_id: String,
    armed: bool,
}

impl PendingHostGuard {
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PendingHostGuard {
    fn drop(&mut self) {
        if self.armed
            && let Ok(mut reg) = self.registry.lock()
        {
            reg.pending_host_keys.remove(&self.host_key);
            reg.pending_session_ids.remove(&self.session_id);
        }
    }
}

/// Concurrent multi-session native client manager keyed by unique `session_id`.
/// Uses a single lock (`SessionRegistry`) so `kill_session` and stdout reader threads can NEVER
/// enter an AB-BA lock-ordering deadlock, and always kills/waits child processes outside the lock.
#[derive(Default)]
pub struct SessionIpcState {
    registry: Arc<Mutex<SessionRegistry>>,
    next_seq: AtomicU64,
}

fn reap_child_with_grace(mut child: Child, grace: Duration) {
    let deadline = Instant::now() + grace;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => break,
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn terminate_active_child_sync(mut active: ActiveChild) {
    if let Ok(line) = serde_json::to_string(&WireIpcCommand::Disconnect) {
        let _ = writeln!(active.stdin, "{line}");
        let _ = active.stdin.flush();
    }
    drop(active.stdin);
    reap_child_with_grace(active.child, Duration::from_millis(220));
}

fn terminate_active_child_async(mut active: ActiveChild) {
    if let Ok(line) = serde_json::to_string(&WireIpcCommand::Disconnect) {
        let _ = writeln!(active.stdin, "{line}");
        let _ = active.stdin.flush();
    }
    drop(active.stdin);
    let child = active.child;
    if std::thread::Builder::new()
        .name("prismlink-reap-child".into())
        .spawn(move || reap_child_with_grace(child, Duration::from_millis(250)))
        .is_err()
    {
        // Thread spawn failed — fallback to synchronous wait on caller thread if needed.
        // Note: `child` was moved into closure only on success, impossible here.
    }
}

impl SessionIpcState {
    fn write_cmd(&self, session_id: Option<&str>, cmd: &WireIpcCommand<'_>) -> Result<(), String> {
        let mut reg = self.registry.lock().unwrap();
        let target_id = if let Some(id) = session_id
            && !id.trim().is_empty()
        {
            id.to_owned()
        } else {
            reg.last_session_id
                .clone()
                .ok_or_else(|| "No active native client session".to_owned())?
        };
        let active = reg
            .sessions
            .get_mut(&target_id)
            .ok_or_else(|| format!("Active native client session '{target_id}' not found"))?;
        let line = serde_json::to_string(cmd).map_err(|e| e.to_string())?;
        writeln!(active.stdin, "{line}").map_err(|e| e.to_string())?;
        active.stdin.flush().map_err(|e| e.to_string())
    }

    pub fn kill_session(&self, session_id: Option<&str>) {
        let removed = {
            let mut reg = self.registry.lock().unwrap();
            let target_id = if let Some(id) = session_id
                && !id.trim().is_empty()
            {
                id.to_owned()
            } else {
                let Some(last) = reg.last_session_id.clone() else {
                    return;
                };
                last
            };
            let (removed, _) = reg.remove_session(&target_id);
            removed
        };
        if let Some(active) = removed {
            terminate_active_child_async(active);
        }
    }

    pub fn kill_all(&self) {
        let drained: Vec<ActiveChild> = {
            let mut reg = self.registry.lock().unwrap();
            reg.last_session_id = None;
            reg.pending_host_keys.clear();
            reg.pending_session_ids.clear();
            reg.sessions.drain().map(|(_, v)| v).collect()
        };
        for active in drained {
            terminate_active_child_sync(active);
        }
    }

    pub fn list_active(&self) -> Vec<LauncherActiveSessionInfo> {
        self.registry
            .lock()
            .unwrap()
            .sessions
            .iter()
            .map(|(sid, c)| LauncherActiveSessionInfo {
                session_id: sid.clone(),
                host_name: c.host_name.clone(),
                target: c.target.clone(),
                host_key: c.host_key.clone(),
                state: c.state,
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

    if let Ok(exe) = prismlink_host_core::tray::current_executable() {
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
    let host_key = canonical_host_key(params.host_id.as_deref(), &params.target);
    let seq = state.next_seq.fetch_add(1, Ordering::Relaxed) + 1;
    let session_id = params
        .session_id
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("sess-{seq}"));
    {
        let mut reg = state.registry.lock().unwrap();
        reg.reserve_session(&host_key, &session_id)
            .map_err(|code| code.to_owned())?;
    }
    let mut pending_guard = PendingHostGuard {
        registry: state.registry.clone(),
        host_key: host_key.clone(),
        session_id: session_id.clone(),
        armed: true,
    };

    let (bin_path, pre_args) = resolve_stream_command();
    info!(
        session_id = %session_id,
        host_key = %host_key,
        stream_bin = %bin_path.display(),
        target = %params.target,
        "Spawning isolated native prismlink stream --session-ipc"
    );

    let base_settings = params.settings.clone().unwrap_or_else(|| {
        ClientSettings::load_from_path(&default_client_settings_path()).unwrap_or_default()
    });
    let mut resolved_settings = base_settings.resolved_for_host(params.host_id.as_deref());
    // Resolve target monitor BEFORE handshake so `MatchClient` (e.g. 2560x1440) and
    // `MatchDisplay` (e.g. 144 Hz) negotiate natively on the very first handshake packet.
    let local_monitors = crate::settings::enumerate_local_monitors(&app);
    let target_is_auto = resolved_settings
        .video
        .target_display
        .as_deref()
        .map(str::trim)
        .is_none_or(|s| s.is_empty() || s.eq_ignore_ascii_case("auto"));
    if target_is_auto && let Some(cur) = local_monitors.iter().find(|m| m.is_current) {
        resolved_settings.video.target_display = Some(cur.id.clone());
    }
    if let Some(target_mon) = crate::settings::resolve_monitor_for_selector(
        &local_monitors,
        resolved_settings.video.target_display.as_deref(),
    ) {
        if resolved_settings.video.resolution_mode == ResolutionMode::MatchClient
            && target_mon.width >= 640
            && target_mon.height >= 480
        {
            resolved_settings.video.width = target_mon.width.clamp(640, 7680) & !1;
            resolved_settings.video.height = target_mon.height.clamp(480, 4320) & !1;
        }
        if resolved_settings.video.fps_mode == FpsMode::MatchDisplay
            && let Some(hz) = target_mon.refresh_rate_hz
        {
            resolved_settings.video.fps = hz.clamp(15, 360);
        }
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
        preferred_ip: params.preferred_ip.as_deref(),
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
    let line = match serde_json::to_string(&connect_cmd) {
        Ok(l) => l,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e.to_string());
        }
    };
    if let Err(e) = writeln!(stdin, "{line}").and_then(|()| stdin.flush()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e.to_string());
    }

    let host_label = params
        .host_name
        .clone()
        .unwrap_or_else(|| params.target.clone());
    let replaced = {
        let mut reg = state.registry.lock().unwrap();
        reg.pending_host_keys.remove(&host_key);
        reg.pending_session_ids.remove(&session_id);
        pending_guard.disarm();
        let prev = reg.sessions.insert(
            session_id.clone(),
            ActiveChild {
                host_key: host_key.clone(),
                host_name: host_label,
                target: params.target.clone(),
                state: SessionLifecycleState::Connecting,
                child,
                stdin,
            },
        );
        reg.last_session_id = Some(session_id.clone());
        prev
    };
    if let Some(old) = replaced {
        terminate_active_child_async(old);
    }

    let registry_arc = state.registry.clone();
    let sid_reader = session_id.clone();
    let keep_open = params.keep_launcher_open;

    let spawn_res = std::thread::Builder::new()
        .name(format!("prismlink-ipc-{sid_reader}"))
        .spawn(move || {
            let reader = BufReader::new(stdout);
            let mut emitted_terminal_event = false;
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
                        if ev_type == "handshake_accepted" || ev_type == "stream_started" {
                            let session_count = {
                                let mut reg = registry_arc.lock().unwrap();
                                if let Some(entry) = reg.sessions.get_mut(&sid_reader) {
                                    entry.state = SessionLifecycleState::Connected;
                                }
                                reg.sessions.len()
                            };
                            if ev_type == "handshake_accepted"
                                && !keep_open
                                && session_count <= 1
                                && let Some(win) = app.get_webview_window("main")
                            {
                                let _ = win.hide();
                            }
                            let _ = app.emit("prismlink://session-event", val);
                        } else if matches!(ev_type, "error" | "approval_denied" | "disconnected") {
                            emitted_terminal_event = true;
                            let (removed, remaining) = {
                                let mut reg = registry_arc.lock().unwrap();
                                reg.remove_session(&sid_reader)
                            };
                            if remaining == 0
                                && let Some(win) = app.get_webview_window("main")
                            {
                                let _ = win.show();
                                let _ = win.unminimize();
                                let _ = win.set_focus();
                            }
                            let _ = app.emit("prismlink://session-event", val);
                            if let Some(active) = removed {
                                terminate_active_child_async(active);
                            }
                        } else if ev_type == "show_launcher" {
                            crate::show_main_window(&app);
                            let _ = app.emit("prismlink://session-event", val);
                        } else if ev_type == "show_clipboard" {
                            crate::toggle_clipboard_window(&app);
                            let _ = app.emit("prismlink://session-event", val);
                        } else {
                            let _ = app.emit("prismlink://session-event", val);
                        }
                    }
                    Err(e) => {
                        warn!(error = %e, raw = %trimmed, "Non-JSON line on prismlink-client stdout");
                    }
                }
            }

            // Reap ONLY this exact session_id entry if it wasn't already removed by a terminal event.
            let (removed, remaining) = {
                let mut reg = registry_arc.lock().unwrap();
                reg.remove_session(&sid_reader)
            };
            if let Some(mut active) = removed {
                let _ = active.child.wait();
            }
            if !emitted_terminal_event {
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
            }
        });
    if let Err(e) = spawn_res {
        let removed = {
            let mut reg = state.registry.lock().unwrap();
            reg.remove_session(&session_id).0
        };
        if let Some(active) = removed {
            terminate_active_child_async(active);
        }
        return Err(e.to_string());
    }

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
    if path.trim().is_empty() || !crate::daemon_ipc::is_user_picked_file(&path) {
        return Err("file must be chosen via the native file picker".into());
    }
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
pub fn focus_session(
    state: State<'_, SessionIpcState>,
    session_id: Option<String>,
) -> Result<(), String> {
    state.write_cmd(session_id.as_deref(), &WireIpcCommand::FocusWindow)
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

    #[test]
    fn canonical_host_key_prefers_normalized_host_id_else_target() {
        assert_eq!(
            canonical_host_key(Some("  ABCD-1234 "), "192.168.1.10:48989"),
            "id:abcd-1234"
        );
        assert_eq!(
            canonical_host_key(Some("   "), "192.168.1.10:48989"),
            "target:192.168.1.10:48989"
        );
        assert_eq!(
            canonical_host_key(None, " [2001:DB8::1]:48989 "),
            "target:[2001:db8::1]:48989"
        );
    }

    #[test]
    fn reserve_host_key_blocks_duplicate_pending_and_releases_on_guard_drop() {
        let registry = Arc::new(Mutex::new(SessionRegistry::default()));
        let key = canonical_host_key(Some("host-abc"), "10.0.0.2:48989");
        {
            let mut reg = registry.lock().unwrap();
            assert!(reg.reserve_session(&key, "sess-1").is_ok());
            assert_eq!(
                reg.reserve_session("id:other-host", "sess-1"),
                Err("session_id_already_exists")
            );
            assert_eq!(
                reg.reserve_session(&key, "sess-2"),
                Err("session_already_connecting")
            );
        }
        {
            let _guard = PendingHostGuard {
                registry: registry.clone(),
                host_key: key.clone(),
                session_id: "sess-1".into(),
                armed: true,
            };
        }
        let mut reg = registry.lock().unwrap();
        assert!(reg.reserve_session(&key, "sess-1").is_ok());
    }
}
