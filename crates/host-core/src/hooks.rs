use std::time::Duration;

use tokio::process::Command;
use tracing::{info, warn};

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
}

/// Run a locally-configured (via loopback `/admin` ONLY) Prep / Undo / App lifecycle command
/// with strict timeout protection and process kill-on-timeout so a hung script never stalls streaming.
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
        };
    }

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
    cmd.env("PRISMLINK_CLIENT_NAME", &ctx.client_name)
        .env("PRISMLINK_APP_ID", &ctx.app_id)
        .env("PRISMLINK_WIDTH", ctx.width.to_string())
        .env("PRISMLINK_HEIGHT", ctx.height.to_string())
        .env("PRISMLINK_FPS", ctx.fps.to_string())
        .kill_on_drop(true);

    info!(kind, cmd = trimmed, app_id = %ctx.app_id, "Executing Host lifecycle hook");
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
            }
        }
        Ok(Err(e)) => {
            warn!(kind, error = %e, "Failed to spawn Host lifecycle hook");
            HookOutcome {
                ok: false,
                detail: format!("{kind} spawn failed: {e}"),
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
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn lifecycle_hook_runs_with_env_and_writes_marker() {
        let marker =
            std::env::temp_dir().join(format!("prismlink-hook-marker-{}.txt", std::process::id()));
        let _ = std::fs::remove_file(&marker);
        let ctx = HookContext {
            client_name: "TestDesktop".into(),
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
        assert_eq!(body, "TestDesktop:1920");
        let _ = std::fs::remove_file(&marker);
    }
}
