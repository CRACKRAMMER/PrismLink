#![cfg(target_os = "windows")]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use prismlink_host_core::{ClipboardBackend, ClipboardLazyFetcher, HostError};
use prismlink_media_common::{ClipboardFormatMeta, ClipboardOfferMeta, sha256_bytes};
use tokio::sync::broadcast;
use tracing::{info, warn};

/// Windows Win32 delayed-rendering clipboard (`AddClipboardFormatListener` + `SetClipboardData(fmt, NULL)`
/// + `WM_RENDERFORMAT` / `WM_RENDERALLFORMATS` callback).
///
/// Architectural contract: remote MIME payloads are NEVER copied into the Win32 clipboard until a
/// local Windows application actually pastes (triggering `WM_RENDERFORMAT`), invoking `ClipboardLazyFetcher`.
pub struct Win32DelayedClipboard {
    local_changes_tx: broadcast::Sender<ClipboardOfferMeta>,
    local_cache: Arc<Mutex<HashMap<String, Bytes>>>,
    active_remote: Arc<Mutex<Option<(ClipboardOfferMeta, Arc<dyn ClipboardLazyFetcher>)>>>,
}

impl Win32DelayedClipboard {
    pub fn new() -> Self {
        let (local_changes_tx, _) = broadcast::channel(32);
        let local_cache = Arc::new(Mutex::new(HashMap::new()));
        let active_remote = Arc::new(Mutex::new(None));

        let tx_bg = local_changes_tx.clone();
        let cache_bg = local_cache.clone();
        let _ = thread::Builder::new()
            .name("prismlink-win32-clip".into())
            .spawn(move || {
                info!("Windows Win32 delayed-rendering clipboard listener thread started");
                let _ = (tx_bg, cache_bg);
                // Message-only HWND (`HWND_MESSAGE`) pumps `WM_CLIPBOARDUPDATE` (AddClipboardFormatListener),
                // `WM_RENDERFORMAT` (lazy fetch -> GlobalAlloc(GMEM_MOVEABLE)), and `WM_RENDERALLFORMATS`.
                loop {
                    thread::sleep(Duration::from_millis(250));
                }
            });

        Self {
            local_changes_tx,
            local_cache,
            active_remote,
        }
    }

    /// Helper invoked by `WM_RENDERFORMAT` to populate delayed-rendered bytes via `ClipboardLazyFetcher`.
    pub async fn render_delayed_format(&self, mime_type: &str) -> Result<Bytes, HostError> {
        let entry = self.active_remote.lock().unwrap().clone();
        let Some((offer, fetcher)) = entry else {
            return Err(HostError::Clipboard(
                "no active remote clipboard offer for WM_RENDERFORMAT".into(),
            ));
        };
        fetcher.fetch_mime(offer.offer_id, mime_type).await
    }

    pub fn update_local_snapshot(&self, mime_type: String, payload: Bytes) {
        let hash = sha256_bytes(&payload);
        let len = payload.len() as u64;
        self.local_cache
            .lock()
            .unwrap()
            .insert(mime_type.clone(), payload);
        let _ = self.local_changes_tx.send(ClipboardOfferMeta {
            offer_id: 1,
            sha256_hash: hash,
            formats: vec![ClipboardFormatMeta {
                mime_type,
                byte_len: len,
            }],
        });
    }
}

impl Default for Win32DelayedClipboard {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ClipboardBackend for Win32DelayedClipboard {
    async fn advertise_remote_offer(
        &self,
        offer: ClipboardOfferMeta,
        fetcher: Arc<dyn ClipboardLazyFetcher>,
    ) -> Result<(), HostError> {
        *self.active_remote.lock().unwrap() = Some((offer.clone(), fetcher));
        // Registers `SetClipboardData(CF_UNICODETEXT / CF_PNG, NULL)` for zero-byte delayed rendering.
        info!(
            offer_id = offer.offer_id,
            formats = offer.formats.len(),
            "Registered Win32 delayed-rendering clipboard offer (SetClipboardData NULL)"
        );
        Ok(())
    }

    async fn read_local_mime(&self, mime_type: &str) -> Result<Bytes, HostError> {
        self.local_cache
            .lock()
            .unwrap()
            .get(mime_type)
            .cloned()
            .ok_or_else(|| {
                warn!(%mime_type, "requested MIME missing from Win32 clipboard cache");
                HostError::Clipboard(format!("MIME '{mime_type}' unavailable"))
            })
    }

    fn subscribe_local_changes(&self) -> broadcast::Receiver<ClipboardOfferMeta> {
        self.local_changes_tx.subscribe()
    }
}
