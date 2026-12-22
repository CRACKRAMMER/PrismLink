//! Cross-platform OS collaboration adapters for `PeerDaemon` (compiled cleanly on all targets):
//! - Native notification display (Linux `notify-send`/DBus, macOS `osascript` UNUserNotification, Windows WinRT/PowerShell)
//! - Native media playback & volume control (Linux MPRIS2, Windows SMTC/WASAPI,
//!   macOS public CoreAudio `osascript` / media controls — zero private `MediaRemote.framework` dependency per Risk #1)
//! - Safe validated `http(s)` URL open via system default browser (`xdg-open` / `open` / `cmd /C start`)

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use std::path::PathBuf;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use std::process::Stdio;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use std::sync::{Arc, OnceLock};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use std::time::Duration;

use async_trait::async_trait;
use prismlink_plugin_core::{
    MediaControlAction, MediaPlatformBridge, NotificationPlatformBridge, SyncedNotification,
    UrlShareHandler, validate_share_url,
};
use prismlink_protocol::DeviceId;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use tokio::process::Command;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use tokio::sync::Semaphore;
use tracing::debug;

#[cfg(any(target_os = "linux", target_os = "macos"))]
const SUBPROC_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
fn subproc_semaphore() -> Arc<Semaphore> {
    static SEM: OnceLock<Arc<Semaphore>> = OnceLock::new();
    Arc::clone(SEM.get_or_init(|| Arc::new(Semaphore::new(8))))
}

/// Prefer canonical system binary paths over mutable `PATH` lookup to mitigate PATH hijacking.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn resolve_system_binary(candidates: &[&str], fallback: &str) -> PathBuf {
    for cand in candidates {
        let p = PathBuf::from(cand);
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from(fallback)
}

#[cfg(target_os = "windows")]
fn resolve_windows_system32(exe: &str) -> PathBuf {
    if let Some(root) = std::env::var_os("SystemRoot") {
        let p = PathBuf::from(root).join("System32").join(exe);
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from(exe)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
async fn run_bounded_helper(program: PathBuf, args: &[&str]) -> bool {
    let Ok(_permit) = subproc_semaphore().try_acquire_owned() else {
        return false;
    };
    let Ok(mut child) = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    else {
        return false;
    };
    matches!(
        tokio::time::timeout(SUBPROC_TIMEOUT, child.wait()).await,
        Ok(Ok(status)) if status.success()
    )
}

/// Safe cross-platform browser launcher (ONLY accepts URLs already validated by `validate_share_url`).
#[derive(Default)]
pub struct SystemUrlShareHandler {
    pub auto_open_enabled: bool,
}

#[async_trait]
impl UrlShareHandler for SystemUrlShareHandler {
    async fn handle_shared_url(&self, _from_peer: DeviceId, url: &str, auto_open: bool) -> bool {
        if !(self.auto_open_enabled && auto_open) {
            return false;
        }
        let Ok(safe_url) = validate_share_url(url) else {
            return false;
        };
        open_validated_url_in_browser(&safe_url).await
    }

    async fn handle_shared_text(&self, from_peer: DeviceId, text: &str, title: &str) {
        debug!(%from_peer, title, len = text.len(), "received shared plain text");
    }
}

pub async fn open_validated_url_in_browser(safe_url: &str) -> bool {
    if validate_share_url(safe_url).is_err() {
        return false;
    }
    #[cfg(target_os = "linux")]
    let res = {
        let Ok(_permit) = subproc_semaphore().try_acquire_owned() else {
            return false;
        };
        let bin = resolve_system_binary(&["/usr/bin/xdg-open", "/bin/xdg-open"], "xdg-open");
        Command::new(bin)
            .arg(safe_url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    };

    #[cfg(target_os = "macos")]
    let res = {
        let Ok(_permit) = subproc_semaphore().try_acquire_owned() else {
            return false;
        };
        let bin = resolve_system_binary(&["/usr/bin/open"], "open");
        Command::new(bin)
            .arg(safe_url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    };

    #[cfg(target_os = "windows")]
    let res = {
        let Ok(_permit) = subproc_semaphore().try_acquire_owned() else {
            return false;
        };
        let bin = resolve_windows_system32("rundll32.exe");
        Command::new(bin)
            .args(["url.dll,FileProtocolHandler", safe_url])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    };

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let res: Result<(), std::io::Error> = Ok(());

    res.is_ok()
}

/// Cross-platform desktop notification center bridge (non-blocking, zero shell string interpolation).
pub struct DesktopNotificationBridge;

#[async_trait]
impl NotificationPlatformBridge for DesktopNotificationBridge {
    async fn show_native_notification(&self, notif: &SyncedNotification, _icon_png: Option<&[u8]>) {
        let summary: String = format!("{} — {}", notif.app_name, notif.title)
            .chars()
            .take(256)
            .collect();
        let body: String = notif.body.chars().take(1024).collect();
        #[cfg(target_os = "linux")]
        {
            let bin =
                resolve_system_binary(&["/usr/bin/notify-send", "/bin/notify-send"], "notify-send");
            let _ = run_bounded_helper(bin, &["--app-name=PrismLink", "--", &summary, &body]).await;
        }
        #[cfg(target_os = "macos")]
        {
            // Pass summary/body via argv to osascript — zero AppleScript string injection!
            let bin = resolve_system_binary(&["/usr/bin/osascript"], "osascript");
            let _ = run_bounded_helper(
                bin,
                &[
                    "-e",
                    "on run argv\ndisplay notification (item 2 of argv) with title (item 1 of argv)\nend run",
                    "--",
                    &summary,
                    &body,
                ],
            )
            .await;
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            debug!(summary, body, "notification synced to UI notification feed");
        }
    }
}

use prismlink_protocol::proto::MediaStateMsg;
#[cfg(target_os = "linux")]
#[path = "platform_adapters/linux.rs"]
mod player;
#[cfg(target_os = "macos")]
#[path = "platform_adapters/macos.rs"]
mod player;
#[cfg(target_os = "windows")]
#[path = "platform_adapters/windows.rs"]
mod player;

pub struct DesktopMediaBridge;

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
#[async_trait]
impl MediaPlatformBridge for DesktopMediaBridge {
    async fn players(&self) -> Result<Vec<MediaStateMsg>, String> {
        player::players().await
    }
    async fn execute_targeted(
        &self,
        player_id: &str,
        action: MediaControlAction,
    ) -> Result<(), String> {
        player::execute(player_id, action).await
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
#[async_trait]
impl MediaPlatformBridge for DesktopMediaBridge {
    async fn players(&self) -> Result<Vec<MediaStateMsg>, String> {
        Err("unsupported".into())
    }
    async fn execute_targeted(&self, _: &str, _: MediaControlAction) -> Result<(), String> {
        Err("unsupported".into())
    }
}

/// Decode only bounded, in-memory bytes from the local player. No remote
/// artwork URL is ever fetched by PrismLink or exposed to another device.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn thumbnail(raw: &[u8]) -> Option<Vec<u8>> {
    use image::{ImageReader, Limits, codecs::jpeg::JpegEncoder};
    if raw.is_empty() || raw.len() > 2 * 1024 * 1024 {
        return None;
    }
    let mut reader = ImageReader::new(std::io::Cursor::new(raw))
        .with_guessed_format()
        .ok()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(24 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?.thumbnail(112, 112).to_rgb8();
    let mut bytes = vec![];
    JpegEncoder::new_with_quality(&mut bytes, 74)
        .encode_image(&image)
        .ok()?;
    (bytes.len() <= 12 * 1024).then_some(bytes)
}
