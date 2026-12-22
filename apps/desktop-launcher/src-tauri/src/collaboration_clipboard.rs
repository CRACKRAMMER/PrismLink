//! User-session clipboard integration. Reuse the platform backends, which discard
//! sensitive selections before reading their payload or advertising a local offer.
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use prismlink_host_core::{ClipboardBackend, ClipboardLazyFetcher, HostError};
use prismlink_media_common::{
    ClipboardFormatMeta, ClipboardOfferMeta, ClipboardOsMetadata, is_sensitive_clipboard_metadata,
    sha256_bytes,
};
use prismlink_peer_daemon::PeerDaemon;
use prismlink_plugin_core::{OsClipboardApplier, PluginContext};
use tokio::sync::Mutex;

const TEXT: &str = "text/plain;charset=utf-8";
const PNG: &str = "image/png";

#[cfg(target_os = "macos")]
pub fn pump_runloop_once(seconds: f64) {
    unsafe extern "C" {
        fn pl_macos_pump_runloop_once(seconds: f64);
    }
    // SAFETY: invoked on the process main thread outside any Tokio `block_on` context.
    unsafe { pl_macos_pump_runloop_once(seconds) };
}

#[cfg(target_os = "macos")]
pub fn pump_until_stopped(stop_flag: &AtomicBool) {
    // NSPasteboard dispatches lazy-fetch callbacks onto the main run loop. Pumping on the main
    // thread outside Tokio `Runtime::block_on` ensures `rt.block_on(...)` inside the ObjC FFI
    // callback never triggers a nested-runtime panic / SIGABRT.
    while !stop_flag.load(Ordering::Acquire) {
        pump_runloop_once(0.025);
    }
}

fn system_backend() -> Result<Arc<dyn ClipboardBackend>, String> {
    #[cfg(target_os = "linux")]
    {
        use prismlink_host_linux::clipboard_wayland::WaylandClipboardBackend;
        let backend = WaylandClipboardBackend::try_new(tokio::runtime::Handle::current())
            .map_err(|e| e.to_string())?;
        Ok(Arc::new(backend))
    }
    #[cfg(target_os = "windows")]
    {
        use prismlink_host_windows::clipboard_win32::Win32DelayedClipboard;
        Ok(Arc::new(Win32DelayedClipboard::new()))
    }
    #[cfg(target_os = "macos")]
    {
        use prismlink_host_macos::clipboard_macos::MacOsPasteboardClipboard;
        Ok(Arc::new(MacOsPasteboardClipboard::new()))
    }
}

struct Selection {
    id: u64,
    mime: &'static str,
    data: Bytes,
}

#[async_trait]
impl ClipboardLazyFetcher for Selection {
    async fn fetch_mime(&self, offer_id: u64, mime_type: &str) -> Result<Bytes, HostError> {
        if self.id != offer_id
            || !(mime_type == self.mime
                || (self.mime == TEXT && matches!(mime_type, "UTF8_STRING" | "text/plain")))
        {
            return Err(HostError::Clipboard(
                "Stale or unsupported clipboard offer".into(),
            ));
        }
        Ok(self.data.clone())
    }
}

#[derive(Default)]
pub struct DesktopClipboard {
    backend: Mutex<Option<Arc<dyn ClipboardBackend>>>,
    serial: AtomicU64,
    has_remote_offer: AtomicBool,
}

#[async_trait]
impl OsClipboardApplier for DesktopClipboard {
    async fn apply_text(&self, text: &str) -> Result<(), String> {
        self.apply(TEXT, Bytes::copy_from_slice(text.as_bytes()))
            .await
    }
    async fn apply_image_png(&self, raw: &[u8]) -> Result<(), String> {
        self.apply(PNG, Bytes::copy_from_slice(raw)).await
    }
}

fn authorized(ctx: &PluginContext, key: &str) -> bool {
    ctx.list_connected_peers()
        .iter()
        .any(|p| ctx.require(p.device_id, key).is_ok())
}

impl DesktopClipboard {
    async fn acquire(&self) -> Result<Arc<dyn ClipboardBackend>, String> {
        let mut guard = self.backend.lock().await;
        if let Some(b) = guard.as_ref() {
            return Ok(b.clone());
        }
        let b = tokio::task::spawn_blocking(system_backend)
            .await
            .map_err(|e| e.to_string())??;
        *guard = Some(b.clone());
        Ok(b)
    }

    async fn apply(&self, mime: &'static str, data: Bytes) -> Result<(), String> {
        let backend = self.acquire().await?;
        let id = self.serial.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let mut formats = vec![ClipboardFormatMeta {
            mime_type: mime.to_owned(),
            byte_len: data.len() as u64,
        }];
        if cfg!(target_os = "linux") && mime == TEXT {
            for alias in ["text/plain", "UTF8_STRING"] {
                formats.push(ClipboardFormatMeta {
                    mime_type: alias.into(),
                    byte_len: data.len() as u64,
                });
            }
        }
        backend
            .advertise_remote_offer(
                ClipboardOfferMeta {
                    offer_id: id,
                    sha256_hash: sha256_bytes(&data),
                    formats,
                },
                Arc::new(Selection { id, mime, data }),
            )
            .await
            .map_err(|e| e.to_string())?;
        self.has_remote_offer.store(true, Ordering::Release);
        Ok(())
    }

    pub async fn monitor(self: Arc<Self>, daemon: Arc<PeerDaemon>) {
        let ctx = daemon.plugin_bus().context();
        let mut changes = None;
        loop {
            let collab_enabled = daemon.status_snapshot().collaboration_enabled;
            let eligible = collab_enabled
                && [
                    "clipboard.send.text",
                    "clipboard.send.image",
                    "clipboard.receive.text",
                    "clipboard.receive.image",
                ]
                .iter()
                .any(|key| authorized(ctx, key));
            if !collab_enabled || (!eligible && !self.has_remote_offer.load(Ordering::Acquire)) {
                changes = None;
                self.has_remote_offer.store(false, Ordering::Release);
                let mut guard = self.backend.lock().await;
                if let Some(b) = guard.take() {
                    let _ = tokio::task::spawn_blocking(move || drop(b)).await;
                }
                drop(guard);
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            }
            let backend = match self.acquire().await {
                Ok(b) => b,
                Err(error) => {
                    tracing::warn!(%error, "Native clipboard unavailable");
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    continue;
                }
            };
            let rx = changes.get_or_insert_with(|| backend.subscribe_local_changes());
            match tokio::time::timeout(Duration::from_secs(1), rx.recv()).await {
                Ok(Ok(offer)) => {
                    self.has_remote_offer.store(false, Ordering::Release);
                    if eligible
                        && let Err(error) = Self::forward(&daemon, backend.as_ref(), offer).await
                    {
                        tracing::debug!(%error, "Clipboard offer not synchronized");
                    }
                }
                Ok(Err(tokio::sync::broadcast::error::RecvError::Closed)) => {
                    changes = None;
                    self.has_remote_offer.store(false, Ordering::Release);
                    let mut guard = self.backend.lock().await;
                    if let Some(b) = guard.take() {
                        let _ = tokio::task::spawn_blocking(move || drop(b)).await;
                    }
                }
                _ => {}
            }
        }
    }

    async fn forward(
        daemon: &PeerDaemon,
        backend: &dyn ClipboardBackend,
        offer: ClipboardOfferMeta,
    ) -> Result<(), String> {
        let meta = ClipboardOsMetadata {
            format_names: offer.formats.iter().map(|f| f.mime_type.clone()).collect(),
            ..Default::default()
        };
        if is_sensitive_clipboard_metadata(&meta) || !daemon.status_snapshot().collaboration_enabled
        {
            return Ok(());
        }
        let ctx = daemon.plugin_bus().context();
        for f in &offer.formats {
            let (rule, is_text) = match f.mime_type.as_str() {
                TEXT | "text/plain" | "UTF8_STRING" => ("clipboard.send.text", true),
                PNG | "image/jpeg" | "image/webp" | "image/bmp" => ("clipboard.send.image", false),
                _ => continue,
            };
            if !authorized(ctx, rule) || f.byte_len > 64 * 1024 * 1024 {
                continue;
            }
            let data = backend
                .read_local_mime(&f.mime_type)
                .await
                .map_err(|e| e.to_string())?;
            // A newer selection can replace the backend cache before this task reads it.
            if f.byte_len != data.len() as u64
                || sha256_bytes(&data) != offer.sha256_hash
                || !authorized(ctx, rule)
            {
                return Ok(());
            }
            if is_text {
                let text = std::str::from_utf8(&data).map_err(|e| e.to_string())?;
                if prismlink_media_common::is_sensitive_prismlink_payload(text)
                    || daemon.matches_active_pairing_pin(text)
                {
                    return Ok(());
                }
                daemon
                    .clipboard()
                    .broadcast_local_text(ctx, text, &meta)
                    .await
                    .map_err(|e| e.to_string())?;
            } else {
                daemon
                    .clipboard()
                    .broadcast_local_image(ctx, &data, &meta)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            break;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn clipboard_offer_is_bound_to_its_generation_and_type() {
        let selection = Selection {
            id: 5,
            mime: TEXT,
            data: Bytes::from_static(b"test"),
        };
        assert_eq!(
            selection.fetch_mime(5, "text/plain").await.unwrap(),
            selection.data
        );
        assert!(selection.fetch_mime(4, TEXT).await.is_err());
        assert!(selection.fetch_mime(5, PNG).await.is_err());
    }
}
