use std::collections::HashMap;
use std::time::{Duration, Instant};

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Metadata describing one MIME representation available in a lazy clipboard offer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardFormatMeta {
    pub mime_type: String,
    pub byte_len: u64,
}

/// Lightweight clipboard offer sent immediately upon copy (Lazy Fetch: zero payload transmitted yet).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClipboardOfferMeta {
    pub offer_id: u64,
    /// SHA-256 digest over canonical payload/MIME metadata used for anti-loop deduplication.
    pub sha256_hash: [u8; 32],
    pub formats: Vec<ClipboardFormatMeta>,
}

pub fn sha256_bytes(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Decision returned by `ClipboardSyncEngine` when a local clipboard change event arrives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocalClipboardDecision {
    /// Genuine new local copy -> broadcast lightweight `ClipboardOfferMeta` to remote peer.
    BroadcastOffer(ClipboardOfferMeta),
    /// Suppressed because hash matches recently applied remote offer or suppression lock is active.
    SuppressedAntiLoop,
}

/// Bidirectional clipboard anti-loop + lazy-fetch coordinator shared by Host & Client.
///
/// Enforces:
/// 1. **SHA-256 hash + short state lock** to completely eliminate A <-> B clipboard echo loops.
/// 2. **Lazy Fetch**: only lightweight MIME metadata + SHA-256 is synced on copy; bulk bytes are
///    chunked over the rate-limited `ChannelId::Clipboard` stream ONLY when the peer actually pastes.
/// 3. **Memory / DoS Guards**: rejects unsolicited `offer_id`s, enforces `max_item_bytes`, caps
///    concurrent in-flight fetches (`MAX_PENDING_FETCHES`), and evicts stale incomplete fetches.
pub struct ClipboardSyncEngine {
    next_offer_id: u64,
    suppression_window: Duration,
    last_remote_hash: Option<[u8; 32]>,
    suppression_until: Option<Instant>,
    active_local_offer: Option<ClipboardOfferMeta>,
    active_remote_offer: Option<ClipboardOfferMeta>,
    /// Rate-limit budget for outbound lazy-fetch chunks (bytes per second).
    max_transfer_bytes_per_sec: u64,
    max_chunk_bytes: usize,
    /// Hard byte ceiling per clipboard item (derived from `clipboard_max_mb`).
    max_item_bytes: usize,
    /// `(offer_id, mime_type)` pairs explicitly requested via outgoing `ClipboardFetchRequest`.
    /// Keying by both `offer_id` AND `mime_type` allows concurrent or sequential multi-format
    /// lazy pastes (e.g., KDE Klipper / Office requesting `text/html` + `text/plain`) without conflict.
    initiated_fetches: HashMap<(u64, String), Instant>,
    pending_fetches: HashMap<(u64, String), PendingLazyFetch>,
}

#[derive(Debug, Clone)]
pub struct PendingLazyFetch {
    pub offer_id: u64,
    pub mime_type: String,
    pub total_bytes: u64,
    pub buffer: Vec<u8>,
    pub updated_at: Instant,
}

impl ClipboardSyncEngine {
    pub const DEFAULT_SUPPRESSION_MS: u64 = 500;
    pub const DEFAULT_CHUNK_BYTES: usize = 32 * 1024;
    pub const DEFAULT_RATE_LIMIT_BPS: u64 = 2 * 1024 * 1024; // 2 MiB/s low-priority ceiling
    pub const DEFAULT_MAX_ITEM_BYTES: usize = 16 * 1024 * 1024; // 16 MiB default cap
    pub const MAX_PENDING_FETCHES: usize = 4;
    pub const PENDING_FETCH_TTL: Duration = Duration::from_secs(30);

    pub fn new() -> Self {
        Self::with_params(
            Duration::from_millis(Self::DEFAULT_SUPPRESSION_MS),
            Self::DEFAULT_CHUNK_BYTES,
            Self::DEFAULT_RATE_LIMIT_BPS,
        )
    }

    pub fn with_params(
        suppression_window: Duration,
        max_chunk_bytes: usize,
        max_transfer_bytes_per_sec: u64,
    ) -> Self {
        Self {
            next_offer_id: 1,
            suppression_window,
            last_remote_hash: None,
            suppression_until: None,
            active_local_offer: None,
            active_remote_offer: None,
            max_transfer_bytes_per_sec: max_transfer_bytes_per_sec.max(16 * 1024),
            max_chunk_bytes: max_chunk_bytes.max(1024),
            max_item_bytes: Self::DEFAULT_MAX_ITEM_BYTES,
            initiated_fetches: HashMap::new(),
            pending_fetches: HashMap::new(),
        }
    }

    pub fn set_max_item_bytes(&mut self, max_bytes: usize) {
        self.max_item_bytes = max_bytes.clamp(64 * 1024, 128 * 1024 * 1024);
    }

    pub fn max_item_bytes(&self) -> usize {
        self.max_item_bytes
    }

    pub fn max_chunk_bytes(&self) -> usize {
        self.max_chunk_bytes
    }

    pub fn max_transfer_bytes_per_sec(&self) -> u64 {
        self.max_transfer_bytes_per_sec
    }

    pub fn active_remote_offer(&self) -> Option<&ClipboardOfferMeta> {
        self.active_remote_offer.as_ref()
    }

    pub fn active_local_offer(&self) -> Option<&ClipboardOfferMeta> {
        self.active_local_offer.as_ref()
    }

    /// Record that the local side explicitly initiated a `ClipboardFetchRequest` for `(offer_id, mime_type)`.
    pub fn register_fetch_request(&mut self, offer_id: u64, mime_type: impl Into<String>) {
        let now = Instant::now();
        self.initiated_fetches
            .retain(|_, started_at| now.duration_since(*started_at) <= Self::PENDING_FETCH_TTL);
        if self.initiated_fetches.len() >= 32 {
            // Evict only the oldest non-pending entry rather than clearing active in-flight fetches (L-2).
            let evict_key = self
                .initiated_fetches
                .iter()
                .filter(|(k, _)| !self.pending_fetches.contains_key(*k))
                .min_by_key(|(_, ts)| *ts)
                .map(|(k, _)| k.clone())
                .or_else(|| {
                    self.initiated_fetches
                        .iter()
                        .min_by_key(|(_, ts)| *ts)
                        .map(|(k, _)| k.clone())
                });
            if let Some(k) = evict_key {
                self.initiated_fetches.remove(&k);
            }
        }
        self.initiated_fetches
            .insert((offer_id, mime_type.into()), now);
    }

    /// Clear a timed-out or cancelled lazy fetch registration so expired keys never leak (L-2).
    pub fn cancel_fetch_request(&mut self, offer_id: u64, mime_type: &str) {
        let key = (offer_id, mime_type.to_owned());
        self.initiated_fetches.remove(&key);
        self.pending_fetches.remove(&key);
    }

    /// Clear all registered fetches for `offer_id` (e.g. on peer `ClipboardFetchCancel`).
    pub fn cancel_offer_fetches(&mut self, offer_id: u64) {
        self.initiated_fetches
            .retain(|(oid, _), _| *oid != offer_id);
        self.pending_fetches.retain(|(oid, _), _| *oid != offer_id);
    }

    /// Called when the OS clipboard observer fires locally.
    pub fn on_local_change(
        &mut self,
        now: Instant,
        sha256_hash: [u8; 32],
        formats: Vec<ClipboardFormatMeta>,
    ) -> LocalClipboardDecision {
        // Guard 1: short time lock immediately after applying a remote offer into the local OS clipboard
        if let Some(until) = self.suppression_until
            && now < until
            && self.last_remote_hash == Some(sha256_hash)
        {
            return LocalClipboardDecision::SuppressedAntiLoop;
        }

        // Guard 2: identical content hash to the currently active remote offer (even after lock expires,
        // e.g., when a compositor re-emits selection ownership events without content change)
        if self.last_remote_hash == Some(sha256_hash) {
            return LocalClipboardDecision::SuppressedAntiLoop;
        }

        // Guard 3: duplicate local event with identical hash to our own last broadcast
        if self
            .active_local_offer
            .as_ref()
            .is_some_and(|o| o.sha256_hash == sha256_hash)
        {
            return LocalClipboardDecision::SuppressedAntiLoop;
        }

        let offer_id = self.next_offer_id;
        self.next_offer_id = self.next_offer_id.wrapping_add(1).max(1);
        let offer = ClipboardOfferMeta {
            offer_id,
            sha256_hash,
            formats,
        };
        // Local user copied genuinely new content: clear remote hash ownership
        self.last_remote_hash = None;
        self.suppression_until = None;
        self.active_local_offer = Some(offer.clone());

        LocalClipboardDecision::BroadcastOffer(offer)
    }

    /// Called when a lightweight `ClipboardOfferMeta` arrives from the remote peer.
    /// Arms the SHA-256 + short suppression lock BEFORE registering delayed rendering with the OS.
    pub fn on_remote_offer(&mut self, now: Instant, offer: ClipboardOfferMeta) -> bool {
        if self
            .active_local_offer
            .as_ref()
            .is_some_and(|local| local.sha256_hash == offer.sha256_hash)
        {
            // Remote echoed back our own copy; ignore.
            return false;
        }
        self.last_remote_hash = Some(offer.sha256_hash);
        self.suppression_until = Some(now + self.suppression_window);
        self.active_remote_offer = Some(offer);
        true
    }

    /// Split a lazily-read local clipboard payload into rate-limited chunks for `ChannelId::Clipboard`.
    pub fn slice_for_lazy_send(&self, data: &[u8]) -> Vec<(u64, Bytes, bool)> {
        if data.is_empty() {
            return vec![(0, Bytes::new(), true)];
        }
        let total = data.len();
        let mut chunks = Vec::new();
        let mut offset = 0usize;
        while offset < total {
            let end = (offset + self.max_chunk_bytes).min(total);
            let is_last = end == total;
            chunks.push((
                offset as u64,
                Bytes::copy_from_slice(&data[offset..end]),
                is_last,
            ));
            offset = end;
        }
        chunks
    }

    /// Ingest an incoming lazy-fetch chunk; returns `Some(complete_bytes)` when `is_last` completes.
    ///
    /// Strictly enforces solicited `offer_id`, `max_item_bytes`, concurrent fetch cap, and TTL eviction (M-3).
    pub fn ingest_lazy_chunk(
        &mut self,
        offer_id: u64,
        mime_type: &str,
        offset: u64,
        total_bytes: u64,
        data: &[u8],
        is_last: bool,
    ) -> Result<Option<Bytes>, String> {
        let now = Instant::now();
        self.pending_fetches
            .retain(|_, v| now.duration_since(v.updated_at) <= Self::PENDING_FETCH_TTL);
        self.initiated_fetches.retain(|k, started_at| {
            self.pending_fetches.contains_key(k)
                || now.duration_since(*started_at) <= Self::PENDING_FETCH_TTL
        });

        let fetch_key = (offer_id, mime_type.to_owned());

        // Strictly require an explicit outgoing fetch request — never allow unsolicited
        // chunks even if `offer_id` matches `active_remote_offer` (R2-H6).
        if !self.initiated_fetches.contains_key(&fetch_key) {
            return Err(format!(
                "unsolicited clipboard fetch chunk rejected for unrequested offer_id={offer_id} mime={mime_type}"
            ));
        }

        // Reject 0-byte non-final keep-alive chunks that would refresh TTL without progress (R2-H6).
        if data.is_empty() && !is_last {
            return Err("empty non-final clipboard fetch chunk rejected".into());
        }

        let max_bytes_u64 = self.max_item_bytes as u64;
        if total_bytes > max_bytes_u64 {
            self.pending_fetches.remove(&fetch_key);
            return Err(format!(
                "clipboard payload {total_bytes} bytes exceeds limit {max_bytes_u64} bytes"
            ));
        }

        if !self.pending_fetches.contains_key(&fetch_key)
            && self.pending_fetches.len() >= Self::MAX_PENDING_FETCHES
        {
            return Err("too many concurrent clipboard fetches in progress".into());
        }

        let prealloc_cap = (total_bytes as usize)
            .min(self.max_item_bytes)
            .min(256 * 1024);
        let entry = self
            .pending_fetches
            .entry(fetch_key.clone())
            .or_insert_with(|| PendingLazyFetch {
                offer_id,
                mime_type: mime_type.to_owned(),
                total_bytes,
                buffer: Vec::with_capacity(prealloc_cap),
                updated_at: now,
            });

        if entry.total_bytes != total_bytes {
            self.pending_fetches.remove(&fetch_key);
            return Err("total_bytes mismatch in lazy clipboard chunk".into());
        }
        if offset != entry.buffer.len() as u64 {
            return Err(format!(
                "non-contiguous clipboard chunk offset {}, expected {}",
                offset,
                entry.buffer.len()
            ));
        }
        let next_len = entry
            .buffer
            .len()
            .checked_add(data.len())
            .ok_or_else(|| "clipboard buffer size overflow".to_owned())?;
        let expected_total = entry.total_bytes;
        if next_len as u64 > expected_total || next_len > self.max_item_bytes {
            self.pending_fetches.remove(&fetch_key);
            return Err(format!(
                "clipboard chunk overflow: {next_len} exceeds limit (total={}, max={})",
                expected_total, self.max_item_bytes
            ));
        }

        entry.buffer.extend_from_slice(data);
        entry.updated_at = now;

        if is_last {
            let completed = self.pending_fetches.remove(&fetch_key).unwrap();
            self.initiated_fetches.remove(&fetch_key);
            if completed.buffer.len() as u64 != completed.total_bytes {
                return Err(format!(
                    "clipboard payload size mismatch: got {}, expected {}",
                    completed.buffer.len(),
                    completed.total_bytes
                ));
            }
            Ok(Some(Bytes::from(completed.buffer)))
        } else {
            Ok(None)
        }
    }
}

impl Default for ClipboardSyncEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_initiated_fetches_cap_does_not_evict_active_inflight_fetch() {
        let mut engine = ClipboardSyncEngine::new();
        // Start an active multi-chunk fetch for offer_id=1 (chunk 0 received -> in pending_fetches).
        engine.register_fetch_request(1, "text/plain");
        let part1 = b"hello-";
        let part2 = b"prismlink";
        let total = (part1.len() + part2.len()) as u64;
        assert_eq!(
            engine
                .ingest_lazy_chunk(1, "text/plain", 0, total, part1, false)
                .unwrap(),
            None
        );

        // Flood 64 additional idle fetch registrations (> cap 32): active in-flight offer_id=1
        // MUST NOT be evicted!
        for offer_id in 2..=65u64 {
            engine.register_fetch_request(offer_id, "text/plain");
        }
        let res = engine
            .ingest_lazy_chunk(1, "text/plain", part1.len() as u64, total, part2, true)
            .expect("active in-flight offer_id=1 must remain registered across cap pressure");
        assert_eq!(res.as_deref(), Some(b"hello-prismlink".as_slice()));
    }
}
