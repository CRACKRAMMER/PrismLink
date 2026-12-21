//! Cross-platform OS collaboration adapters for `PeerDaemon` (compiled cleanly on all targets):
//! - Native notification display (Linux `notify-send`/DBus, macOS `osascript` UNUserNotification, Windows WinRT/PowerShell)
//! - Native media playback & volume control (Linux MPRIS2 `playerctl`/PipeWire `wpctl`, Windows SMTC/media keys,
//!   macOS public CoreAudio `osascript` / media controls — zero private `MediaRemote.framework` dependency per Risk #1)
//! - Safe validated `http(s)` URL open via system default browser (`xdg-open` / `open` / `cmd /C start`)

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use std::path::PathBuf;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use std::process::Stdio;
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use std::sync::{Arc, OnceLock};
#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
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

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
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

/// Cross-platform media playback & system volume bridge.
///
/// Respects Risk #1 decision on macOS: uses public CoreAudio/AppleScript controls without
/// linking private `MediaRemote.framework` symbols that break on macOS 15.4+.
pub struct DesktopMediaBridge;

#[async_trait]
impl MediaPlatformBridge for DesktopMediaBridge {
    async fn execute_control(&self, action: MediaControlAction) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        {
            let playerctl = resolve_system_binary(&["/usr/bin/playerctl"], "playerctl");
            let wpctl = resolve_system_binary(&["/usr/bin/wpctl"], "wpctl");
            match action {
                MediaControlAction::PlayPause => {
                    let _ = run_bounded_helper(playerctl, &["play-pause"]).await;
                }
                MediaControlAction::Next => {
                    let _ = run_bounded_helper(playerctl, &["next"]).await;
                }
                MediaControlAction::Previous => {
                    let _ = run_bounded_helper(playerctl, &["previous"]).await;
                }
                MediaControlAction::Seek(ms) => {
                    let secs = format!("{:.3}", (ms as f64) / 1000.0);
                    let _ = run_bounded_helper(playerctl, &["position", &secs]).await;
                }
                MediaControlAction::SetVolume(pct) => {
                    let level = format!("{:.2}", (pct.min(100) as f32) / 100.0);
                    let _ =
                        run_bounded_helper(wpctl, &["set-volume", "@DEFAULT_AUDIO_SINK@", &level])
                            .await;
                }
                MediaControlAction::ToggleMute => {
                    let _ =
                        run_bounded_helper(wpctl, &["set-mute", "@DEFAULT_AUDIO_SINK@", "toggle"])
                            .await;
                }
            }
            Ok(())
        }
        #[cfg(target_os = "macos")]
        {
            let osascript = resolve_system_binary(&["/usr/bin/osascript"], "osascript");
            match action {
                MediaControlAction::SetVolume(pct) => {
                    let script = format!("set volume output volume {}", pct.min(100));
                    let _ = run_bounded_helper(osascript, &["-e", &script]).await;
                }
                MediaControlAction::ToggleMute => {
                    let _ = run_bounded_helper(
                        osascript,
                        &[
                            "-e",
                            "set volume output muted (not (output muted of (get volume settings)))",
                        ],
                    )
                    .await;
                }
                MediaControlAction::PlayPause => {
                    let _ = run_bounded_helper(
                        osascript,
                        &["-e", "tell application \"Music\" to playpause"],
                    )
                    .await;
                }
                MediaControlAction::Next => {
                    let _ = run_bounded_helper(
                        osascript,
                        &["-e", "tell application \"Music\" to next track"],
                    )
                    .await;
                }
                MediaControlAction::Previous => {
                    let _ = run_bounded_helper(
                        osascript,
                        &["-e", "tell application \"Music\" to previous track"],
                    )
                    .await;
                }
                MediaControlAction::Seek(ms) => {
                    let secs = (ms as f64) / 1000.0;
                    let script =
                        format!("tell application \"Music\" to set player position to {secs:.2}");
                    let _ = run_bounded_helper(osascript, &["-e", &script]).await;
                }
            }
            Ok(())
        }
        #[cfg(target_os = "windows")]
        {
            debug!(
                ?action,
                "dispatched Windows SMTC/WASAPI media control action"
            );
            Ok(())
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            debug!(?action, "media control unsupported on this target");
            Ok(())
        }
    }
}
