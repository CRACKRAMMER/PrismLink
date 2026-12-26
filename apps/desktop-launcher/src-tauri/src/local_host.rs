use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use prismlink_host_core::{AdminSessionStateFile, default_admin_session_path};
use serde::Serialize;
use tauri::State;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

#[cfg(target_os = "linux")]
const SYSTEMD_USER_UNIT: &str = "prismlink.service";
#[cfg(target_os = "linux")]
const LEGACY_SYSTEMD_USER_UNIT: &str = "prismlink-host.service";

#[derive(Default)]
pub struct LocalHostManager {
    spawned_child: Mutex<Option<Child>>,
    running_flag: Arc<AtomicBool>,
    lifecycle_lock: tokio::sync::Mutex<()>,
}

impl LocalHostManager {
    pub fn is_host_running(&self) -> bool {
        self.running_flag.load(Ordering::Acquire)
    }

    pub fn set_host_running(&self, running: bool) {
        self.running_flag.store(running, Ordering::Release);
    }

    /// Gracefully terminate a GUI-owned child unless it was detached on exit.
    /// This leaves `systemd --user` services untouched.
    /// Sends `/admin/api/shutdown` first and polls up to 1.5s so the Host can broadcast
    /// `SessionTerminated` + RFC 6762 mDNS Goodbye before forcing `kill()`.
    pub fn shutdown_managed_child(&self) {
        if let Some(mut child) = self.spawned_child.lock().unwrap().take() {
            let child_pid = child.id();
            request_local_host_graceful_shutdown_sync(Some(child_pid));
            let deadline = std::time::Instant::now() + Duration::from_millis(1500);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if std::time::Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(30));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                }
            }
            self.running_flag.store(false, Ordering::Release);
        }
    }

    /// Release ownership of a GUI-spawned child `prismlink host` without terminating it so the
    /// background host daemon (and its native Linux `ksni` tray) continues running after the GUI
    /// window exits.
    #[cfg(target_os = "linux")]
    pub fn detach_managed_child(&self) {
        let _ = self.spawned_child.lock().unwrap().take();
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LocalHostServiceStatus {
    pub running: bool,
    pub admin_port: Option<u16>,
    pub managed_by: String, // "systemd-user" | "child-process" | "external" | "stopped"
}

#[cfg(target_os = "linux")]
fn systemctl_bin() -> &'static str {
    if std::path::Path::new("/usr/bin/systemctl").exists() {
        "/usr/bin/systemctl"
    } else if std::path::Path::new("/bin/systemctl").exists() {
        "/bin/systemctl"
    } else {
        "systemctl"
    }
}

#[cfg(target_os = "linux")]
fn has_systemd_unit(unit: &str) -> bool {
    Command::new(systemctl_bin())
        .args(["--user", "cat", unit])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(target_os = "linux")]
fn is_systemd_unit_active(unit: &str) -> bool {
    Command::new(systemctl_bin())
        .args(["--user", "is-active", "--quiet", unit])
        .status()
        .is_ok_and(|s| s.success())
}

#[cfg(target_os = "linux")]
struct CachedSystemdProbe {
    checked_at: Instant,
    value: Option<&'static str>,
}

#[cfg(target_os = "linux")]
fn active_unit_cache() -> &'static Mutex<Option<CachedSystemdProbe>> {
    static CACHE: OnceLock<Mutex<Option<CachedSystemdProbe>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

#[cfg(target_os = "linux")]
fn available_unit_cache() -> &'static Mutex<Option<CachedSystemdProbe>> {
    static CACHE: OnceLock<Mutex<Option<CachedSystemdProbe>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn invalidate_systemd_caches() {
    #[cfg(target_os = "linux")]
    {
        *active_unit_cache().lock().unwrap() = None;
        *available_unit_cache().lock().unwrap() = None;
    }
}

fn active_systemd_unit_name() -> Option<&'static str> {
    #[cfg(target_os = "linux")]
    {
        if let Some(c) = active_unit_cache().lock().unwrap().as_ref()
            && c.checked_at.elapsed() < Duration::from_secs(3)
        {
            return c.value;
        }
        let val = if is_systemd_unit_active(SYSTEMD_USER_UNIT) {
            Some(SYSTEMD_USER_UNIT)
        } else if is_systemd_unit_active(LEGACY_SYSTEMD_USER_UNIT) {
            Some(LEGACY_SYSTEMD_USER_UNIT)
        } else {
            None
        };
        *active_unit_cache().lock().unwrap() = Some(CachedSystemdProbe {
            checked_at: Instant::now(),
            value: val,
        });
        val
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn available_systemd_unit_name() -> Option<&'static str> {
    #[cfg(target_os = "linux")]
    {
        if let Some(c) = available_unit_cache().lock().unwrap().as_ref()
            && c.checked_at.elapsed() < Duration::from_secs(10)
        {
            return c.value;
        }
        let val = if has_systemd_unit(SYSTEMD_USER_UNIT) {
            Some(SYSTEMD_USER_UNIT)
        } else if has_systemd_unit(LEGACY_SYSTEMD_USER_UNIT) {
            Some(LEGACY_SYSTEMD_USER_UNIT)
        } else {
            None
        };
        *available_unit_cache().lock().unwrap() = Some(CachedSystemdProbe {
            checked_at: Instant::now(),
            value: val,
        });
        val
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

/// Resolve unified `prismlink host` command `(executable, pre_args)`.
/// Uses `std::env::current_exe()` self-re-exec by default so single-binary deployments
/// (Arch/RPM/DEB/AppImage/MSI/DMG) never depend on a second executable.
pub fn resolve_host_command() -> (PathBuf, Vec<&'static str>) {
    if let Ok(env_path) = std::env::var("PRISMLINK_HOST_BIN") {
        let trimmed = env_path.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            let is_legacy = p
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|n| n.to_ascii_lowercase().contains("prismlink-host"));
            return if is_legacy {
                (p, Vec::new())
            } else {
                (p, vec!["host"])
            };
        }
    }
    if let Ok(exe) = prismlink_host_core::tray::current_executable() {
        return (exe, vec!["host"]);
    }
    let bin_name = if cfg!(target_os = "windows") {
        "prismlink.exe"
    } else {
        "prismlink"
    };
    (PathBuf::from(bin_name), vec!["host"])
}

/// Strictly validate local `/admin/api/*` proxy paths against CRLF injection,
/// request smuggling, control characters, and dot-segment path traversal (C-1/H-3).
pub(crate) fn validate_admin_api_path(path: &str) -> Result<(), String> {
    if !path.starts_with("/admin/api/") {
        return Err("Only /admin/api/* routes may be proxied".into());
    }
    if path.len() > 1024 {
        return Err("Admin API path exceeds maximum length".into());
    }
    if path.contains("..") || path.contains("//") || path.contains('\\') || path.contains('#') {
        return Err("Invalid path traversal or duplicate slash in admin API path".into());
    }
    for b in path.bytes() {
        let allowed = b.is_ascii_alphanumeric()
            || matches!(
                b,
                b'/' | b'-'
                    | b'_'
                    | b'.'
                    | b'~'
                    | b'?'
                    | b'&'
                    | b'='
                    | b'%'
                    | b':'
                    | b'@'
                    | b'+'
                    | b','
                    | b';'
            );
        if !allowed {
            return Err("Disallowed character in admin API path".into());
        }
    }
    // Reject percent-encoded CR/LF, dot, or slash/backslash traversal attempts.
    let lower = path.to_ascii_lowercase();
    for forbidden in ["%0d", "%0a", "%00", "%2e", "%2f", "%5c"] {
        if lower.contains(forbidden) {
            return Err("Disallowed percent-encoded sequence in admin API path".into());
        }
    }
    Ok(())
}

const MAX_LOCAL_ADMIN_RESPONSE_BYTES: u64 = 4 * 1024 * 1024;

/// Verify the PID recorded in `admin_session.json` is alive and owned by the current user
/// before transmitting our local Bearer token (defends against stale-port token leak; R2-M1).
fn verify_local_host_pid(pid: u32) -> Result<(), String> {
    if pid == 0 {
        return Err("Invalid PID in admin_session.json".into());
    }
    #[cfg(target_os = "linux")]
    {
        let parse_euid = |path: &str| -> Option<u32> {
            let content = std::fs::read_to_string(path).ok()?;
            for line in content.lines() {
                if let Some(rest) = line.strip_prefix("Uid:") {
                    let mut cols = rest.split_whitespace();
                    let _real = cols.next()?;
                    let effective = cols.next()?;
                    return effective.parse::<u32>().ok();
                }
            }
            None
        };
        let self_euid = parse_euid("/proc/self/status")
            .ok_or_else(|| "Unable to determine current user UID".to_owned())?;
        let target_euid = parse_euid(&format!("/proc/{pid}/status")).ok_or_else(|| {
            format!("Local PrismLink Host process (pid {pid}) is no longer running")
        })?;
        if target_euid != self_euid {
            return Err(format!(
                "Refusing to send admin token to pid {pid} owned by UID {target_euid} (expected {self_euid})"
            ));
        }
        // Verify executable basename matches `prismlink` (unified binary or legacy `prismlink-host`)
        // so a reused PID owned by the same user cannot capture the loopback Bearer token (L-4).
        let exe_ok = std::fs::read_link(format!("/proc/{pid}/exe"))
            .ok()
            .and_then(|p| {
                p.file_name()
                    .and_then(|s| s.to_str())
                    .map(|s| s.trim_end_matches(" (deleted)").to_ascii_lowercase())
            })
            .or_else(|| {
                std::fs::read_to_string(format!("/proc/{pid}/comm"))
                    .ok()
                    .map(|s| s.trim().to_ascii_lowercase())
            })
            .is_some_and(|name| name.contains("prismlink"));
        if !exe_ok {
            return Err(format!(
                "Refusing to send admin token to pid {pid}: executable is not prismlink"
            ));
        }
    }
    #[cfg(target_os = "macos")]
    {
        // Direct kernel syscalls (zero fork/exec): `proc_pidinfo(PROC_PIDTBSDINFO)` for owner UID,
        // `libc::geteuid()` for current user UID, and `proc_pidpath()` for executable verification.
        let mut bsd_info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let expected_size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let ret = unsafe {
            libc::proc_pidinfo(
                pid as libc::c_int,
                libc::PROC_PIDTBSDINFO,
                0,
                (&mut bsd_info as *mut libc::proc_bsdinfo).cast(),
                expected_size,
            )
        };
        if ret < expected_size {
            return Err(format!(
                "Local PrismLink Host process (pid {pid}) is no longer running"
            ));
        }
        let self_uid = unsafe { libc::geteuid() };
        let target_uid = bsd_info.pbi_uid;
        if target_uid != self_uid {
            return Err(format!(
                "Refusing to send admin token to pid {pid} owned by UID {target_uid} (expected {self_uid})"
            ));
        }
        let mut path_buf = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        let path_len = unsafe {
            libc::proc_pidpath(
                pid as libc::c_int,
                path_buf.as_mut_ptr().cast(),
                path_buf.len() as u32,
            )
        };
        if path_len <= 0 {
            return Err(format!("Failed querying executable path for pid {pid}"));
        }
        let exe_path = String::from_utf8_lossy(&path_buf[..path_len as usize]).to_ascii_lowercase();
        let basename = exe_path.rsplit('/').next().unwrap_or("");
        if !basename.contains("prismlink") {
            return Err(format!(
                "Refusing to send admin token to pid {pid}: executable '{basename}' is not prismlink"
            ));
        }
    }
    #[cfg(target_os = "windows")]
    {
        use std::ffi::c_void;

        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        const TOKEN_QUERY: u32 = 0x0008;
        const TOKEN_USER: u32 = 1;

        #[repr(C)]
        struct SidAndAttributes {
            sid: *mut c_void,
            _attributes: u32,
        }

        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn OpenProcess(access: u32, inherit_handle: i32, pid: u32) -> *mut c_void;
            fn GetCurrentProcess() -> *mut c_void;
            fn QueryFullProcessImageNameW(
                process: *mut c_void,
                flags: u32,
                exe_name: *mut u16,
                size: *mut u32,
            ) -> i32;
            fn CloseHandle(handle: *mut c_void) -> i32;
        }
        #[link(name = "advapi32")]
        unsafe extern "system" {
            fn OpenProcessToken(
                process: *mut c_void,
                desired_access: u32,
                token_handle: *mut *mut c_void,
            ) -> i32;
            fn GetTokenInformation(
                token_handle: *mut c_void,
                token_info_class: u32,
                token_info: *mut c_void,
                token_info_len: u32,
                return_len: *mut u32,
            ) -> i32;
            fn EqualSid(sid1: *mut c_void, sid2: *mut c_void) -> i32;
        }

        struct OwnedHandle(*mut c_void);
        impl Drop for OwnedHandle {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    unsafe {
                        CloseHandle(self.0);
                    }
                }
            }
        }

        fn read_token_user_buf(proc_handle: *mut c_void) -> Result<Vec<usize>, String> {
            let mut tok: *mut c_void = std::ptr::null_mut();
            if unsafe { OpenProcessToken(proc_handle, TOKEN_QUERY, &mut tok) } == 0 || tok.is_null()
            {
                return Err("OpenProcessToken failed".to_owned());
            }
            let _tok_guard = OwnedHandle(tok);
            let mut needed: u32 = 0;
            unsafe {
                GetTokenInformation(tok, TOKEN_USER, std::ptr::null_mut(), 0, &mut needed);
            }
            if needed == 0 || needed > 65_536 {
                return Err("GetTokenInformation size query failed".to_owned());
            }
            let words = (needed as usize).div_ceil(std::mem::size_of::<usize>());
            let mut buf = vec![0usize; words];
            if unsafe {
                GetTokenInformation(
                    tok,
                    TOKEN_USER,
                    buf.as_mut_ptr() as *mut c_void,
                    needed,
                    &mut needed,
                )
            } == 0
            {
                return Err("GetTokenInformation(TokenUser) failed".to_owned());
            }
            Ok(buf)
        }

        let proc_handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if proc_handle.is_null() {
            return Err(format!(
                "Local PrismLink Host process (pid {pid}) is no longer running or inaccessible"
            ));
        }
        let _proc_guard = OwnedHandle(proc_handle);

        let mut img_buf = [0u16; 1024];
        let mut img_len = img_buf.len() as u32;
        if unsafe { QueryFullProcessImageNameW(proc_handle, 0, img_buf.as_mut_ptr(), &mut img_len) }
            == 0
        {
            return Err(format!("Failed querying executable path for pid {pid}"));
        }
        let exe_path = String::from_utf16_lossy(&img_buf[..img_len as usize]).to_ascii_lowercase();
        let basename = exe_path.rsplit(['\\', '/']).next().unwrap_or("");
        if !basename.contains("prismlink") {
            return Err(format!(
                "Refusing to send admin token to pid {pid}: executable '{basename}' is not prismlink"
            ));
        }

        let target_buf = read_token_user_buf(proc_handle)
            .map_err(|e| format!("Failed verifying owner SID of pid {pid}: {e}"))?;
        let self_buf = read_token_user_buf(unsafe { GetCurrentProcess() })
            .map_err(|e| format!("Failed reading current user SID: {e}"))?;
        let target_sid = unsafe { (*(target_buf.as_ptr() as *const SidAndAttributes)).sid };
        let self_sid = unsafe { (*(self_buf.as_ptr() as *const SidAndAttributes)).sid };
        if target_sid.is_null()
            || self_sid.is_null()
            || unsafe { EqualSid(target_sid, self_sid) } == 0
        {
            return Err(format!(
                "Refusing to send admin token to pid {pid}: process owner SID does not match current user"
            ));
        }
    }
    Ok(())
}

/// Synchronous loopback `POST /admin/api/shutdown` used during Tauri process teardown so a
/// GUI-spawned child `prismlink host` emits `SessionTerminated` + mDNS Goodbye before exit.
fn request_local_host_graceful_shutdown_sync(expected_pid: Option<u32>) {
    use std::io::Write;
    let session_path = default_admin_session_path();
    let Ok(session) = AdminSessionStateFile::read_from(&session_path) else {
        return;
    };
    if let Some(pid) = expected_pid
        && session.pid != pid
    {
        return;
    }
    if verify_local_host_pid(session.pid).is_err() {
        return;
    }
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], session.port));
    let Ok(mut stream) = std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(300))
    else {
        return;
    };
    let _ = stream.set_write_timeout(Some(Duration::from_millis(300)));
    let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
    let payload = "{}";
    let req = format!(
        "POST /admin/api/shutdown HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         Authorization: Bearer {tok}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {len}\r\n\
         Connection: close\r\n\r\n{payload}",
        port = session.port,
        tok = session.bearer_token,
        len = payload.len()
    );
    let _ = stream.write_all(req.as_bytes());
    let _ = stream.flush();
}

#[derive(Clone)]
struct VerifiedAdminSession {
    mtime: Option<SystemTime>,
    verified_at: Instant,
    session: AdminSessionStateFile,
}

fn admin_session_cache() -> &'static Mutex<Option<VerifiedAdminSession>> {
    static CACHE: OnceLock<Mutex<Option<VerifiedAdminSession>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn invalidate_admin_session_cache() {
    *admin_session_cache().lock().unwrap() = None;
}

/// Load and verify `admin_session.json`, reusing the verified `(pid, mtime, token)` entry in memory
/// until the file's mtime changes, 15s elapse, or a connection fails.
async fn load_verified_admin_session() -> Result<AdminSessionStateFile, String> {
    let session_path = default_admin_session_path();
    let mtime = std::fs::metadata(&session_path)
        .ok()
        .and_then(|m| m.modified().ok());
    if let Some(cached) = admin_session_cache().lock().unwrap().clone()
        && cached.mtime == mtime
        && mtime.is_some()
        && cached.verified_at.elapsed() < Duration::from_secs(15)
    {
        return Ok(cached.session);
    }
    let session = AdminSessionStateFile::read_from(&session_path)
        .map_err(|_| "Local PrismLink Host is not running or /admin is disabled".to_owned())?;
    let host_pid = session.pid;
    tokio::task::spawn_blocking(move || verify_local_host_pid(host_pid))
        .await
        .map_err(|e| format!("Local Host PID verification task failed: {e}"))??;
    *admin_session_cache().lock().unwrap() = Some(VerifiedAdminSession {
        mtime,
        verified_at: Instant::now(),
        session: session.clone(),
    });
    Ok(session)
}

/// Open an authenticated loopback SSE stream (`GET /admin/api/events`) to the running local Host.
pub(crate) async fn connect_admin_sse() -> Result<BufReader<TcpStream>, String> {
    let session = load_verified_admin_session().await?;
    let addr = format!("127.0.0.1:{}", session.port);
    let mut stream =
        match tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(&addr)).await {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                invalidate_admin_session_cache();
                return Err(format!("Local Host /admin unreachable ({addr}): {e}"));
            }
            Err(_) => {
                invalidate_admin_session_cache();
                return Err("Timed out connecting to local Host /admin".to_owned());
            }
        };
    let req = format!(
        "GET /admin/api/events HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         Authorization: Bearer {tok}\r\n\
         Accept: text/event-stream\r\n\
         Connection: keep-alive\r\n\r\n",
        port = session.port,
        tok = session.bearer_token
    );
    stream
        .write_all(req.as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    stream.flush().await.map_err(|e| e.to_string())?;

    let mut reader = BufReader::new(stream);
    let mut status_line = String::new();
    let n = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut status_line))
        .await
        .map_err(|_| "Timed out waiting for SSE headers".to_owned())?
        .map_err(|e| e.to_string())?;
    if n == 0 {
        return Err("SSE stream closed before headers".into());
    }
    let status = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse::<u16>().ok())
        .unwrap_or(500);
    // Drain remaining HTTP response headers until blank line.
    loop {
        let mut hdr = String::new();
        let h_n = tokio::time::timeout(Duration::from_secs(5), reader.read_line(&mut hdr))
            .await
            .map_err(|_| "Timed out draining SSE headers".to_owned())?
            .map_err(|e| e.to_string())?;
        if h_n == 0 || hdr == "\r\n" || hdr == "\n" {
            break;
        }
    }
    if status != 200 {
        return Err(format!("HTTP {status}: SSE endpoint rejected request"));
    }
    Ok(reader)
}

/// Pure Rust loopback proxy to `127.0.0.1:<port>/admin/api/*` using the `0600` local Bearer token.
/// Zero CORS loosening is ever required on `/admin`.
pub(crate) async fn proxy_admin_http(
    method: &str,
    path: &str,
    body: Option<&str>,
) -> Result<serde_json::Value, String> {
    validate_admin_api_path(path)?;
    let session = load_verified_admin_session().await?;

    let addr = format!("127.0.0.1:{}", session.port);
    let mut stream =
        match tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(&addr)).await {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                invalidate_admin_session_cache();
                return Err(format!("Local Host /admin unreachable ({addr}): {e}"));
            }
            Err(_) => {
                invalidate_admin_session_cache();
                return Err("Timed out connecting to local Host /admin".to_owned());
            }
        };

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
    tokio::time::timeout(
        Duration::from_secs(5),
        (&mut stream)
            .take(MAX_LOCAL_ADMIN_RESPONSE_BYTES + 1)
            .read_to_end(&mut resp_bytes),
    )
    .await
    .map_err(|_| "Timed out reading local Host /admin response".to_owned())?
    .map_err(|e| e.to_string())?;
    if resp_bytes.len() as u64 > MAX_LOCAL_ADMIN_RESPONSE_BYTES {
        return Err("Local Host /admin response exceeded 4 MiB safety limit".to_owned());
    }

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

pub(crate) async fn live_host_session() -> Option<AdminSessionStateFile> {
    let session = load_verified_admin_session().await.ok()?;
    match tokio::time::timeout(
        Duration::from_millis(250),
        TcpStream::connect(("127.0.0.1", session.port)),
    )
    .await
    {
        Ok(Ok(_)) => Some(session),
        _ => {
            invalidate_admin_session_cache();
            None
        }
    }
}

pub async fn query_local_host_status(
    mgr: &LocalHostManager,
) -> Result<LocalHostServiceStatus, String> {
    let session = live_host_session().await;
    let probe_ok = session.is_some();
    mgr.set_host_running(probe_ok);

    let systemd_active = if probe_ok {
        tokio::task::spawn_blocking(active_systemd_unit_name)
            .await
            .ok()
            .flatten()
            .is_some()
    } else {
        false
    };

    let has_live_child = {
        let mut guard = mgr.spawned_child.lock().unwrap();
        if let Some(child) = guard.as_mut() {
            match child.try_wait() {
                Ok(Some(_)) => {
                    *guard = None;
                    false
                }
                _ => true,
            }
        } else {
            false
        }
    };
    let managed_by = if !probe_ok {
        "stopped"
    } else if systemd_active {
        "systemd-user"
    } else if has_live_child {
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

pub async fn start_local_host_inner(
    mgr: &LocalHostManager,
) -> Result<LocalHostServiceStatus, String> {
    let _lifecycle_guard = mgr.lifecycle_lock.lock().await;
    invalidate_systemd_caches();
    invalidate_admin_session_cache();
    // Already running? Fast return without respawning.
    let current = query_local_host_status(mgr).await?;
    if current.running {
        return Ok(current);
    }

    // Prefer `systemd --user` (`prismlink.service`) when installed on Linux;
    // otherwise self-re-exec `prismlink host --enable-web --no-tray` as a managed child.
    let unit = tokio::task::spawn_blocking(available_systemd_unit_name)
        .await
        .ok()
        .flatten();
    if let Some(unit_name) = unit {
        let status = tokio::task::spawn_blocking(move || {
            #[cfg(target_os = "linux")]
            let bin = systemctl_bin();
            #[cfg(not(target_os = "linux"))]
            let bin = "systemctl";
            Command::new(bin)
                .args(["--user", "start", unit_name])
                .status()
        })
        .await
        .map_err(|e| format!("systemctl task failed: {e}"))?
        .map_err(|e| format!("systemctl --user start failed: {e}"))?;
        if !status.success() {
            return Err(format!("systemctl --user start {unit_name} failed"));
        }
    } else {
        let prev_child = mgr.spawned_child.lock().unwrap().take();
        if let Some(mut old) = prev_child {
            let _ = tokio::task::spawn_blocking(move || {
                let _ = old.kill();
                let _ = old.wait();
            })
            .await;
        }
        let (bin, pre_args) = resolve_host_command();
        let data_dir = prismlink_host_core::default_host_data_dir();
        let mut cmd = Command::new(&bin);
        cmd.args(&pre_args)
            .arg("--enable-web")
            .arg("--data-dir")
            .arg(&data_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit());
        #[cfg(not(target_os = "linux"))]
        cmd.arg("--no-tray");
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::process::CommandExt;
            // Put the spawned Linux host daemon in its own process group so it can take over
            // the tray when the user exits the launcher with remote access enabled.
            cmd.process_group(0);
        }
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let child = cmd
            .spawn()
            .map_err(|e| format!("Failed to launch prismlink host ({}): {e}", bin.display()))?;
        *mgr.spawned_child.lock().unwrap() = Some(child);
    }

    for _ in 0..20 {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let st = query_local_host_status(mgr).await?;
        if st.running {
            return Ok(st);
        }
    }
    query_local_host_status(mgr).await
}

pub async fn stop_local_host_inner(
    mgr: &LocalHostManager,
) -> Result<LocalHostServiceStatus, String> {
    let _lifecycle_guard = mgr.lifecycle_lock.lock().await;
    invalidate_systemd_caches();
    invalidate_admin_session_cache();
    let active_unit = tokio::task::spawn_blocking(active_systemd_unit_name)
        .await
        .ok()
        .flatten();
    if let Some(unit_name) = active_unit {
        let _ = tokio::task::spawn_blocking(move || {
            #[cfg(target_os = "linux")]
            let bin = systemctl_bin();
            #[cfg(not(target_os = "linux"))]
            let bin = "systemctl";
            Command::new(bin)
                .args(["--user", "stop", unit_name])
                .status()
        })
        .await;
    } else {
        let _ = proxy_admin_http("POST", "/admin/api/shutdown", Some("{}")).await;
        let maybe_child = mgr.spawned_child.lock().unwrap().take();
        if let Some(mut child) = maybe_child {
            let _ = tokio::task::spawn_blocking(move || {
                // Bounded graceful wait (3s) so a wedged child can never hang UI shutdown forever.
                let deadline = std::time::Instant::now() + Duration::from_secs(3);
                loop {
                    match child.try_wait() {
                        Ok(Some(_)) => break,
                        Ok(None) if std::time::Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        _ => {
                            let _ = child.kill();
                            let _ = child.wait();
                            break;
                        }
                    }
                }
            })
            .await;
        }
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    query_local_host_status(mgr).await
}

#[tauri::command]
pub async fn local_host_status(
    mgr: State<'_, LocalHostManager>,
) -> Result<LocalHostServiceStatus, String> {
    query_local_host_status(mgr.inner()).await
}

#[tauri::command]
pub async fn start_local_host(
    mgr: State<'_, LocalHostManager>,
) -> Result<LocalHostServiceStatus, String> {
    start_local_host_inner(mgr.inner()).await
}

#[tauri::command]
pub async fn stop_local_host(
    mgr: State<'_, LocalHostManager>,
) -> Result<LocalHostServiceStatus, String> {
    stop_local_host_inner(mgr.inner()).await
}

#[tauri::command]
pub async fn get_host_autostart() -> Result<bool, String> {
    #[cfg(target_os = "linux")]
    {
        let unit_enabled = tokio::task::spawn_blocking(|| {
            if let Some(unit) = available_systemd_unit_name() {
                return Some(
                    Command::new(systemctl_bin())
                        .args(["--user", "is-enabled", "--quiet", unit])
                        .status()
                        .is_ok_and(|s| s.success()),
                );
            }
            None
        })
        .await
        .ok()
        .flatten();
        if let Some(enabled) = unit_enabled {
            return Ok(enabled);
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            let plist = home
                .join("Library/LaunchAgents")
                .join("com.crackrammer.prismlink.host.plist");
            if plist.exists() {
                return Ok(true);
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        let reg_exists = tokio::task::spawn_blocking(|| {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            Command::new("reg.exe")
                .args([
                    "query",
                    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run",
                    "/v",
                    "PrismLinkHost",
                ])
                .creation_flags(CREATE_NO_WINDOW)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        })
        .await
        .unwrap_or(false);
        if reg_exists {
            return Ok(true);
        }
    }
    let path = prismlink_host_core::default_host_settings_path();
    let from_settings = prismlink_host_core::PersistedHostSettings::load_or_default(&path)
        .ok()
        .flatten()
        .is_some_and(|s| s.autostart_enabled);
    Ok(from_settings)
}

#[tauri::command]
pub async fn set_host_autostart(enabled: bool) -> Result<bool, String> {
    let settings_path = prismlink_host_core::default_host_settings_path();
    invalidate_systemd_caches();
    let mut settings = prismlink_host_core::PersistedHostSettings::load_or_default(&settings_path)
        .map_err(|e| e.to_string())?
        .unwrap_or_default();
    settings.autostart_enabled = enabled;
    let start_minimized = settings.start_minimized_tray;

    #[cfg(target_os = "linux")]
    let handled_by_systemd = {
        if let Some(unit) = tokio::task::spawn_blocking(available_systemd_unit_name)
            .await
            .ok()
            .flatten()
        {
            let action = if enabled { "enable" } else { "disable" };
            let ok = tokio::task::spawn_blocking(move || {
                Command::new(systemctl_bin())
                    .args(["--user", action, unit])
                    .status()
                    .is_ok_and(|s| s.success())
            })
            .await
            .unwrap_or(false);
            if !ok {
                return Err(format!("systemctl --user {action} {unit} failed"));
            }
            true
        } else {
            false
        }
    };
    #[cfg(not(target_os = "linux"))]
    let handled_by_systemd = false;

    settings
        .save_atomic(&settings_path)
        .map_err(|e| e.to_string())?;
    if !handled_by_systemd {
        tokio::task::spawn_blocking(move || {
            prismlink_host_core::power::sync_host_autostart(enabled, start_minimized);
        })
        .await
        .map_err(|e| e.to_string())?;
    }
    // Best-effort sync to a live Host daemon if currently running.
    let body = serde_json::json!({ "autostart_enabled": enabled }).to_string();
    let _ = proxy_admin_http("PATCH", "/admin/api/settings", Some(&body)).await;
    Ok(enabled)
}

#[tauri::command]
pub async fn local_admin_request(
    method: String,
    path: String,
    body: Option<String>,
) -> Result<serde_json::Value, String> {
    validate_admin_api_path(&path)?;
    let m = method.to_ascii_uppercase();
    if !matches!(m.as_str(), "GET" | "POST" | "PATCH" | "DELETE") {
        return Err(format!("Unsupported HTTP method: {m}"));
    }
    // Enforce native file-picker authorization before proxying Host file push so a compromised
    // WebView cannot exfiltrate arbitrary local files via `/admin/api/files/send`.
    if m == "POST"
        && (path == "/admin/api/files/send" || path.starts_with("/admin/api/files/send?"))
    {
        let raw_path = body
            .as_deref()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(raw).ok())
            .and_then(|v| v["path"].as_str().map(str::to_owned))
            .unwrap_or_default();
        if raw_path.trim().is_empty() || !crate::daemon_ipc::is_user_picked_file(&raw_path) {
            return Err("file must be chosen via the native file picker".into());
        }
    }
    proxy_admin_http(&m, &path, body.as_deref()).await
}

#[cfg(test)]
mod tests {
    use super::{resolve_host_command, validate_admin_api_path};

    #[test]
    fn resolve_host_command_defaults_to_self_reexec_host_subcommand() {
        let (exe, args) = resolve_host_command();
        assert!(!exe.as_os_str().is_empty());
        assert_eq!(args, vec!["host"]);
    }

    #[test]
    fn tauri_local_admin_request_rejects_crlf_and_traversal() {
        assert!(validate_admin_api_path("/admin/api/overview").is_ok());
        assert!(validate_admin_api_path("/admin/api/settings").is_ok());
        assert!(validate_admin_api_path("/admin/api/devices/abc_123-def").is_ok());
        assert!(validate_admin_api_path("/admin/api/audit?limit=50&offset=0").is_ok());

        // Reject CRLF / HTTP request smuggling
        assert!(validate_admin_api_path("/admin/api/overview HTTP/1.1\r\nX-Injected: 1").is_err());
        assert!(validate_admin_api_path("/admin/api/overview\r\n").is_err());
        assert!(validate_admin_api_path("/admin/api/overview\n").is_err());
        assert!(validate_admin_api_path("/admin/api/overview%0d%0aHost:evil").is_err());

        // Reject path traversal & outside /admin/api/
        assert!(validate_admin_api_path("/admin/api/../shutdown").is_err());
        assert!(validate_admin_api_path("/admin/api/%2e%2e/shutdown").is_err());
        assert!(validate_admin_api_path("/admin/api//overview").is_err());
        assert!(validate_admin_api_path("/admin/index.html").is_err());
        assert!(validate_admin_api_path("/api/status").is_err());
    }
}
