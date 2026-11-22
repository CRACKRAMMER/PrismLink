#![cfg(target_os = "macos")]

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::Bytes;
use prismlink_host_core::{ClipboardBackend, ClipboardLazyFetcher, HostError};
use prismlink_media_common::{ClipboardFormatMeta, ClipboardOfferMeta, sha256_bytes};
use tokio::sync::broadcast;
use tracing::{info, warn};

/// macOS `NSPasteboard` delayed-rendering clipboard (`changeCount` polling +
/// `NSPasteboardItemDataProvider` lazy fetch on paste).
pub struct MacOsPasteboardClipboard {
    local_changes_tx: broadcast::Sender<ClipboardOfferMeta>,
    local_cache: Arc<Mutex<HashMap<String, Bytes>>>,
    active_remote: Arc<Mutex<Option<(ClipboardOfferMeta, Arc<dyn ClipboardLazyFetcher>)>>>,
}

impl MacOsPasteboardClipboard {
    pub fn new() -> Self {
        let (local_changes_tx, _) = broadcast::channel(32);
        Self {
            local_changes_tx,
            local_cache: Arc::new(Mutex::new(HashMap::new())),
            active_remote: Arc::new(Mutex::new(None)),
        }
    }

    /// Invoked by Objective-C `pasteboard:item:provideDataForType:` delegate when local app pastes.
    pub async fn provide_data_for_type(&self, mime_type: &str) -> Result<Bytes, HostError> {
        let entry = self.active_remote.lock().unwrap().clone();
        let Some((offer, fetcher)) = entry else {
            return Err(HostError::Clipboard(
                "no active remote NSPasteboard offer".into(),
            ));
        };
        fetcher.fetch_mime(offer.offer_id, mime_type).await
    }

    pub fn publish_local_change(&self, mime_type: String, data: Bytes) {
        let hash = sha256_bytes(&data);
        let len = data.len() as u64;
        self.local_cache
            .lock()
            .unwrap()
            .insert(mime_type.clone(), data);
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

impl Default for MacOsPasteboardClipboard {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ClipboardBackend for MacOsPasteboardClipboard {
    async fn advertise_remote_offer(
        &self,
        offer: ClipboardOfferMeta,
        fetcher: Arc<dyn ClipboardLazyFetcher>,
    ) -> Result<(), HostError> {
        *self.active_remote.lock().unwrap() = Some((offer.clone(), fetcher));
        info!(
            offer_id = offer.offer_id,
            formats = offer.formats.len(),
            "Registered NSPasteboardItemDataProvider lazy offer"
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
                warn!(%mime_type, "requested MIME missing from NSPasteboard cache");
                HostError::Clipboard(format!("MIME '{mime_type}' unavailable"))
            })
    }

    fn subscribe_local_changes(&self) -> broadcast::Receiver<ClipboardOfferMeta> {
        self.local_changes_tx.subscribe()
    }
}
