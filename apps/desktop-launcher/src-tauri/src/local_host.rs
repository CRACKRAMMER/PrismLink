use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use prismlink_host_core::{AdminSessionStateFile, default_admin_session_path};
use serde::Serialize;
use tauri::State;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[derive(Default)]
pub struct LocalHostManager {
    spawned_child: Mutex<Option<Child>>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalHostServiceStatus {
    pub running: bool,
    pub admin_port: Option<u16>,
    pub managed_by: String, // "systemd-user" | "child-process" | "external" | "stopped"
}

fn has_systemd_user_unit() -> bool {
    #[cfg(target_os = "linux")]
    {
        Command::new("systemctl")
            .args(["--user", "cat", "prismlink-host.service"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

fn is_systemd_user_active() -> bool {
    #[cfg(target_os = "linux")]
    {
        Command::new("systemctl")
            .args(["--user", "is-active", "--quiet", "prismlink-host.service"])
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

fn resolve_host_binary() -> PathBuf {
    if let Ok(env_path) = std::env::var("PRISMLINK_HOST_BIN") {
        let trimmed = env_path.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    let bin_name = if cfg!(target_os = "windows") {
        "prismlink-host.exe"
    } else {
        "prismlink-host"
    };
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(bin_name);
        if sibling.is_file() {
            return sibling;
        }
        for anc in dir.ancestors().take(8) {
            let rel = anc.join("target").join("release").join(bin_name);
            if rel.is_file() {
                return rel;
            }
            let dbg = anc.join("target").join("debug").join(bin_name);
            if dbg.is_file() {
                return dbg;
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        for anc in cwd.ancestors().take(4) {
            let rel = anc.join("target").join("release").join(bin_name);
            if rel.is_file() {
                return rel;
            }
            let dbg = anc.join("target").join("debug").join(bin_name);
            if dbg.is_file() {
                return dbg;
            }
        }
    }
    PathBuf::from(bin_name)
}

/// Pure Rust loopback proxy to `127.0.0.1:<port>/admin/api/*` using the `0600` local Bearer token.
/// Zero CORS loosening is ever required on `/admin`.
async fn proxy_admin_http(
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<serde_json::Value, String> {
    let session_path = default_admin_session_path();
    let session = AdminSessionStateFile::read_from(&session_path)
        .map_err(|_| "Local PrismLink Host is not running or /admin is disabled".to_owned())?;

    let addr = format!("127.0.0.1:{}", session.port);
    let mut stream = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(&addr))
        .await
        .map_err(|_| "Timed out connecting to local Host /admin".to_owned())?
        .map_err(|e| format!("Local Host /admin unreachable ({addr}): {e}"))?;

    let payload = body.unwrap_or("");
    let req = format!(
        "{method} {path} HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         Authorization: Bearer {tok}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {len}\r\n\
         Connection: close\r\n\r\n{payload}",
        port = session.port,
        tok = session.bearer_token,
        len = payload.len()
    );
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    stream.flush().await.map_err(|e| e.to_string())?;

    let mut resp_bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_end(&mut resp_bytes))
        .await
        .map_err(|_| "Timed out reading local Host /admin response".to_owned())?
        .map_err(|e| e.to_string())?;

    let text = String::from_utf8_lossy(&resp_bytes);
    let (head, resp_body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| "Malformed HTTP response from local Host /admin".to_owned())?;
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(500);
    if !(200..300).contains(&status) {
        return Err(format!("HTTP {status}: {resp_body}"));
    }
    serde_json::from_str(resp_body).map_err(|e| format!("Invalid JSON from /admin: {e}"))
}

#[tauri::command]
pub async fn local_host_status(
    mgr: State<'_, LocalHostManager>,
) -> Result<LocalHostServiceStatus, String> {
    let session_path = default_admin_session_path();
    let session = AdminSessionStateFile::read_from(&session_path).ok();
    let probe_ok = if let Some(s) = &session {
        tokio::time::timeout(
            Duration::from_millis(250),
            TcpStream::connect(format!("127.0.0.1:{}", s.port)),
        )
        .await
        .is_ok_and(|r| r.is_ok())
    } else {
        false
    };

    let managed_by = if !probe_ok {
        "stopped"
    } else if is_systemd_user_active() {
        "systemd-user"
    } else if mgr.spawned_child.lock().unwrap().is_some() {
        "child-process"
    } else {
        "external"
    };

    Ok(LocalHostServiceStatus {
        running: probe_ok,
        admin_port: if probe_ok {
            session.map(|s| s.port)
        } else {
            None
        },
        managed_by: managed_by.to_owned(),
    })
}

#[tauri::command]
pub async fn start_local_host(
    mgr: State<'_, LocalHostManager>,
) -> Result<LocalHostServiceStatus, String> {
    // Guardrail #6: On Linux, prefer `systemd --user` (`prismlink-host.service`) first;
    // fall back to spawning a managed child process only if no user unit exists.
    if has_systemd_user_unit() {
        let status = Command::new("systemctl")
            .args(["--user", "start", "prismlink-host.service"])
            .status()
            .map_err(|e| format!("systemctl --user start failed: {e}"))?;
        if !status.success() {
            return Err("systemctl --user start prismlink-host.service failed".into());
        }
    } else {
        let bin = resolve_host_binary();
        let child = Command::new(&bin)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| format!("Failed to launch prismlink-host ({}): {e}", bin.display()))?;
        *mgr.spawned_child.lock().unwrap() = Some(child);
    }

    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let st = local_host_status(mgr.clone()).await?;
        if st.running {
            return Ok(st);
        }
    }
    local_host_status(mgr).await
}

#[tauri::command]
pub async fn stop_local_host(
    mgr: State<'_, LocalHostManager>,
) -> Result<LocalHostServiceStatus, String> {
    if is_systemd_user_active() {
        let _ = Command::new("systemctl")
            .args(["--user", "stop", "prismlink-host.service"])
            .status();
    } else {
        let _ = proxy_admin_http("POST", "/admin/api/shutdown", Some("{}")).await;
        if let Some(mut child) = mgr.spawned_child.lock().unwrap().take() {
            let _ = child.wait();
        }
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    local_host_status(mgr).await
}

#[tauri::command]
pub async fn local_admin_request(
    method: String,
    path: String,
    body: Option<String>,
) -> Result<serde_json::Value, String> {
    if !path.starts_with("/admin/api/") {
        return Err("Only /admin/api/* routes may be proxied".into());
    }
    let m = method.to_ascii_uppercase();
    if !matches!(m.as_str(), "GET" | "POST" | "PATCH" | "DELETE") {
        return Err(format!("Unsupported HTTP method: {m}"));
    }
    proxy_admin_http(&m, &path, body.as_deref()).await
}
