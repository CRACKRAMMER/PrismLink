use std::collections::HashMap;
use std::process::Stdio;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use prismlink_media_common::parse_safe_argv_template;
use tokio::process::Command;
use tracing::{info, warn};

/// Tracks live detached `app_launch` children by PID so `terminate_launched_app_group`
/// NEVER signals a PID that has already exited and been recycled by the OS.
/// Value holds `Mutex<bool>` (`true` once the child has exited; locked across reap & kill).
static LAUNCHED_APP_GROUPS: OnceLock<Mutex<HashMap<u32, Arc<Mutex<bool>>>>> = OnceLock::new();

fn launched_app_groups() -> &'static Mutex<HashMap<u32, Arc<Mutex<bool>>>> {
    LAUNCHED_APP_GROUPS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Maximum execution time for user-configured local Prep/Undo hooks (Guardrail #4).
pub const HOOK_EXECUTION_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone)]
pub struct HookContext {
    pub client_name: String,
    pub app_id: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}

#[derive(Debug, Clone)]
pub struct HookOutcome {
    pub ok: bool,
    pub detail: String,
    pub spawned_pid: Option<u32>,
}

/// Strictly sanitize untrusted remote peer metadata (`client_name`, `app_id`) before exporting into
/// child hook environment variables so Windows `cmd.exe /C` `%VAR%` expansion or unquoted Unix shells
/// can NEVER trigger shell command injection (fixes C-2).
pub fn sanitize_hook_env_value(raw: &str, fallback: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|&c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ' '))
        .take(64)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        fallback.to_owned()
    } else {
        trimmed.to_owned()
    }
}

/// Run a locally-configured (via loopback `/admin` ONLY) Prep / Undo lifecycle command
/// with strict 15s timeout protection, kill-on-timeout, and sanitized remote environment variables.
pub async fn run_lifecycle_hook(
    kind: &str,
    command_str: &str,
    working_dir: Option<&str>,
    ctx: &HookContext,
) -> HookOutcome {
    let trimmed = command_str.trim();
    if trimmed.is_empty() {
        return HookOutcome {
            ok: true,
            detail: "empty hook skipped".to_owned(),
            spawned_pid: None,
        };
    }

    let safe_client = sanitize_hook_env_value(&ctx.client_name, "client");
    let safe_app = sanitize_hook_env_value(&ctx.app_id, "desktop");

    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("cmd.exe");
        c.args(["/C", trimmed]);
        c
    };
    #[cfg(not(target_os = "windows"))]
    let mut cmd = {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", trimmed]);
        c
    };

    if let Some(dir) = working_dir
        && !dir.trim().is_empty()
    {
        cmd.current_dir(dir.trim());
    }
    cmd.env("PRISMLINK_CLIENT_NAME", &safe_client)
        .env("PRISMLINK_APP_ID", &safe_app)
        .env("PRISMLINK_WIDTH", ctx.width.to_string())
        .env("PRISMLINK_HEIGHT", ctx.height.to_string())
        .env("PRISMLINK_FPS", ctx.fps.to_string())
        .kill_on_drop(true);

    info!(kind, cmd = trimmed, app_id = %safe_app, "Executing Host lifecycle hook");
    match tokio::time::timeout(HOOK_EXECUTION_TIMEOUT, cmd.output()).await {
        Ok(Ok(out)) => {
            let code = out.status.code().unwrap_or(-1);
            let ok = out.status.success();
            let stderr_snip = String::from_utf8_lossy(&out.stderr)
                .trim()
                .chars()
                .take(120)
                .collect::<String>();
            if !ok {
                warn!(kind, code, stderr = %stderr_snip, "Host lifecycle hook exited non-zero");
            }
            HookOutcome {
                ok,
                detail: if stderr_snip.is_empty() {
                    format!("{kind} exit={code}")
                } else {
                    format!("{kind} exit={code}: {stderr_snip}")
                },
                spawned_pid: None,
            }
        }
        Ok(Err(e)) => {
            warn!(kind, error = %e, "Failed to spawn Host lifecycle hook");
            HookOutcome {
                ok: false,
                detail: format!("{kind} spawn failed: {e}"),
                spawned_pid: None,
            }
        }
        Err(_) => {
            warn!(
                kind,
                timeout_secs = HOOK_EXECUTION_TIMEOUT.as_secs(),
                "Host lifecycle hook timed out and was killed"
            );
            HookOutcome {
                ok: false,
                detail: format!(
                    "{kind} timed out after {}s",
                    HOOK_EXECUTION_TIMEOUT.as_secs()
                ),
                spawned_pid: None,
            }
        }
    }
}

/// Launch a foreground application/game configured in `app.launch_cmd` detached (without the 15s
/// `cmd.output()` + `kill_on_drop` timeout that would otherwise terminate long-running games!).
/// Prefers direct shell-free argv execution when the command contains no shell operators.
pub fn spawn_detached_app_launch(
    command_str: &str,
    working_dir: Option<&str>,
    ctx: &HookContext,
) -> HookOutcome {
    let trimmed = command_str.trim();
    if trimmed.is_empty() {
        return HookOutcome {
            ok: true,
            detail: "empty app_launch skipped".to_owned(),
            spawned_pid: None,
        };
    }

    let safe_client = sanitize_hook_env_value(&ctx.client_name, "client");
    let safe_app = sanitize_hook_env_value(&ctx.app_id, "desktop");

    let mut cmd = if let Ok(mut argv) = parse_safe_argv_template(trimmed) {
        let prog = argv.remove(0);
        let mut c = std::process::Command::new(prog);
        c.args(argv);
        c
    } else {
        #[cfg(target_os = "windows")]
        let c = {
            let mut inner = std::process::Command::new("cmd.exe");
            inner.args(["/C", trimmed]);
            inner
        };
        #[cfg(not(target_os = "windows"))]
        let c = {
            let mut inner = std::process::Command::new("/bin/sh");
            inner.args(["-c", trimmed]);
            inner
        };
        c
    };

    if let Some(dir) = working_dir
        && !dir.trim().is_empty()
    {
        cmd.current_dir(dir.trim());
    }
    cmd.env("PRISMLINK_CLIENT_NAME", &safe_client)
        .env("PRISMLINK_APP_ID", &safe_app)
        .env("PRISMLINK_WIDTH", ctx.width.to_string())
        .env("PRISMLINK_HEIGHT", ctx.height.to_string())
        .env("PRISMLINK_FPS", ctx.fps.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    // Place the launched foreground app into its own Unix session/process group so
    // `quit_app_on_disconnect` can cleanly terminate the entire child tree via `-pgid`.
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // SAFETY: `setsid()` is async-signal-safe per POSIX and executes in the forked child before exec.
        unsafe {
            cmd.pre_exec(|| {
                let _ = libc::setsid();
                Ok(())
            });
        }
    }

    info!(cmd = trimmed, app_id = %safe_app, "Spawning detached Host app_launch");
    match cmd.spawn() {
        Ok(mut child) => {
            let pid = child.id();
            let exited_guard = Arc::new(Mutex::new(false));
            {
                launched_app_groups()
                    .lock()
                    .unwrap()
                    .insert(pid, exited_guard.clone());
            }
            // Wait for exit WITHOUT allowing PID recycling until we flip `exited_guard = true`:
            // - On Unix, `waitid(P_PID, pid, WEXITED | WNOWAIT)` blocks until exit while leaving
            //   the zombie unreaped so the kernel CANNOT recycle `pid`; we then lock `exited_guard`,
            //   mark exited, remove from map, and reap via `child.wait()`.
            // - On Windows, `Child` holds an open process HANDLE which prevents PID reuse until
            //   `drop(child)`, so we wait, mark `exited_guard = true`, remove from map, then drop.
            std::thread::spawn(move || {
                #[cfg(unix)]
                {
                    let pgid = pid as libc::pid_t;
                    loop {
                        // SAFETY: Zeroed `siginfo_t` filled by POSIX `waitid(..., WEXITED | WNOWAIT)`.
                        let mut si: libc::siginfo_t = unsafe { std::mem::zeroed() };
                        let ret = unsafe {
                            libc::waitid(
                                libc::P_PID,
                                pid as libc::id_t,
                                &mut si,
                                libc::WEXITED | libc::WNOWAIT,
                            )
                        };
                        if ret == 0 {
                            break;
                        }
                        if std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                            continue;
                        }
                        break;
                    }
                    let _ = child.wait();
                    // If a `/bin/sh -c` wrapper backgrounded child processes inside `-pgid`, the
                    // kernel holds `pgid` non-recyclable while any member stays alive. Keep the
                    // map entry active so `terminate_launched_app_group` can still clean up the
                    // surviving process group on disconnect (L-4).
                    if pgid > 1 {
                        while unsafe { libc::kill(-pgid, 0) } == 0 {
                            std::thread::sleep(Duration::from_millis(500));
                        }
                    }
                    let mut exited = exited_guard.lock().unwrap();
                    *exited = true;
                    drop(exited);
                }
                #[cfg(not(unix))]
                {
                    let _ = child.wait();
                    let mut exited = exited_guard.lock().unwrap();
                    *exited = true;
                    drop(exited);
                    drop(child);
                }
                let mut map = launched_app_groups().lock().unwrap();
                if map
                    .get(&pid)
                    .is_some_and(|cur| Arc::ptr_eq(cur, &exited_guard))
                {
                    map.remove(&pid);
                }
            });
            HookOutcome {
                ok: true,
                detail: format!("app_launch spawned pid={pid}"),
                spawned_pid: Some(pid),
            }
        }
        Err(e) => {
            warn!(error = %e, "Failed to spawn detached app_launch");
            HookOutcome {
                ok: false,
                detail: format!("app_launch spawn failed: {e}"),
                spawned_pid: None,
            }
        }
    }
}

/// Gracefully terminate a detached app process group spawned by `spawn_detached_app_launch`
/// when the client disconnects with `quit_app_on_disconnect = true`.
/// Verifies against `LAUNCHED_APP_GROUPS` while the child's PID is pinned (unreaped/open HANDLE)
/// so an already-exited recycled PID can NEVER be signaled.
pub fn terminate_launched_app_group(pid: u32) {
    if pid == 0 {
        return;
    }
    let Some(exited_guard) = launched_app_groups().lock().unwrap().get(&pid).cloned() else {
        return;
    };
    #[cfg(unix)]
    {
        let pgid = pid as libc::pid_t;
        if pgid <= 1 {
            return;
        }
        {
            let exited = exited_guard.lock().unwrap();
            if *exited {
                return;
            }
            info!(
                pgid,
                "Terminating launched app process group (SIGTERM -> 2s SIGKILL fallback)"
            );
            // SAFETY: Holding `exited_guard` guarantees the reaper thread has NOT reaped `pid`,
            // so the OS cannot have recycled `pgid` to an unrelated process.
            unsafe {
                let _ = libc::kill(-pgid, libc::SIGTERM);
            }
        }
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(2));
            let exited = exited_guard.lock().unwrap();
            if *exited {
                return;
            }
            // SAFETY: Still unreaped and still owned by our launched session group.
            unsafe {
                if libc::kill(-pgid, 0) == 0 {
                    let _ = libc::kill(-pgid, libc::SIGKILL);
                }
            }
        });
    }
    #[cfg(target_os = "windows")]
    {
        let exited = exited_guard.lock().unwrap();
        if *exited {
            return;
        }
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hook_env_sanitization_strips_shell_and_cmd_metacharacters() {
        assert_eq!(
            sanitize_hook_env_value("foo&calc.exe|whoami>$(id)`rm`%TEMP%\n;bar", "fallback"),
            "foocalc.exewhoamiidrmTEMPbar"
        );
        assert_eq!(sanitize_hook_env_value("&&&$$$", "fallback"), "fallback");
        assert_eq!(
            sanitize_hook_env_value("My-Laptop_01.local", "fallback"),
            "My-Laptop_01.local"
        );
        let huge = "a".repeat(200);
        assert_eq!(sanitize_hook_env_value(&huge, "fallback").len(), 64);
    }

    #[tokio::test]
    async fn lifecycle_hook_runs_with_env_and_writes_marker() {
        let marker =
            std::env::temp_dir().join(format!("prismlink-hook-marker-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let ctx = HookContext {
            client_name: "TestDesktop;echo pwned".into(),
            app_id: "desktop".into(),
            width: 1920,
            height: 1080,
            fps: 60,
        };
        let cmd = format!(
            "printf '%s:%s' \"$PRISMLINK_CLIENT_NAME\" \"$PRISMLINK_WIDTH\" > {}",
            marker.display()
        );
        let outcome = run_lifecycle_hook("prep", &cmd, None, &ctx).await;
        assert!(outcome.ok, "hook failed: {}", outcome.detail);
        let body = std::fs::read_to_string(&marker).unwrap();
        assert_eq!(body, "TestDesktopecho pwned:1920");
        let _ = std::fs::remove_file(&marker);
    }

    #[cfg(unix)]
    #[test]
    fn detached_app_launch_isolates_pgid_and_terminates_cleanly() {
        let ctx = HookContext {
            client_name: "Test".into(),
            app_id: "sleep-app".into(),
            width: 1920,
            height: 1080,
            fps: 60,
        };
        let out = spawn_detached_app_launch("sleep 30", None, &ctx);
        assert!(out.ok, "spawn failed: {}", out.detail);
        let pid = out.spawned_pid.expect("expected spawned pid");
        terminate_launched_app_group(pid);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let mut exited = false;
        while std::time::Instant::now() < deadline {
            // Reap if zombie, or check kill(pid, 0)
            let mut status = 0;
            let _ = unsafe { libc::waitpid(pid as libc::pid_t, &mut status, libc::WNOHANG) };
            let alive = unsafe { libc::kill(pid as libc::pid_t, 0) } == 0;
            if !alive {
                exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            exited,
            "expected detached sleep app pgid {pid} to exit after SIGTERM"
        );
    }

    #[cfg(unix)]
    #[test]
    fn terminate_launched_app_group_skips_already_exited_and_unknown_pids() {
        // Calling with our own PID (never spawned via `spawn_detached_app_launch`) must be a no-op!
        terminate_launched_app_group(std::process::id());

        let ctx = HookContext {
            client_name: "Test".into(),
            app_id: "short-lived".into(),
            width: 1920,
            height: 1080,
            fps: 60,
        };
        let out = spawn_detached_app_launch("true", None, &ctx);
        assert!(out.ok, "spawn failed: {}", out.detail);
        let pid = out.spawned_pid.expect("expected spawned pid");
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline {
            if !launched_app_groups().lock().unwrap().contains_key(&pid) {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(
            !launched_app_groups().lock().unwrap().contains_key(&pid),
            "expected short-lived child pid {pid} to be removed after reaping"
        );
        // Must safely no-op once removed.
        terminate_launched_app_group(pid);
    }
}
