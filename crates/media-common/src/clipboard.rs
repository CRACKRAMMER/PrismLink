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
/// Enforces both mandatory `AGENTS.md` invariants:
/// 1. **SHA-256 hash + short state lock** to completely eliminate A <-> B clipboard echo loops.
/// 2. **Lazy Fetch**: only lightweight MIME metadata + SHA-256 is synced on copy; bulk bytes are
///    chunked over the rate-limited `ChannelId::Clipboard` stream ONLY when the peer actually pastes.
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
    pending_fetches: HashMap<u64, PendingLazyFetch>,
}

#[derive(Debug, Clone)]
pub struct PendingLazyFetch {
    pub offer_id: u64,
    pub mime_type: String,
    pub total_bytes: u64,
    pub buffer: Vec<u8>,
}

impl ClipboardSyncEngine {
    pub const DEFAULT_SUPPRESSION_MS: u64 = 500;
    pub const DEFAULT_CHUNK_BYTES: usize = 32 * 1024;
    pub const DEFAULT_RATE_LIMIT_BPS: u64 = 2 * 1024 * 1024; // 2 MiB/s low-priority ceiling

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
            pending_fetches: HashMap::new(),
        }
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
    pub fn ingest_lazy_chunk(
        &mut self,
        offer_id: u64,
        mime_type: &str,
        offset: u64,
        total_bytes: u64,
        data: &[u8],
        is_last: bool,
    ) -> Result<Option<Bytes>, String> {
        let entry = self
            .pending_fetches
            .entry(offer_id)
            .or_insert_with(|| PendingLazyFetch {
                offer_id,
                mime_type: mime_type.to_owned(),
                total_bytes,
                buffer: Vec::with_capacity(total_bytes.min(8 * 1024 * 1024) as usize),
            });

        if entry.mime_type != mime_type {
            return Err("mime_type mismatch in lazy clipboard chunk".into());
        }
        if offset as usize != entry.buffer.len() {
            return Err(format!(
                "non-contiguous clipboard chunk offset {}, expected {}",
                offset,
                entry.buffer.len()
            ));
        }
        entry.buffer.extend_from_slice(data);

        if is_last {
            let completed = self.pending_fetches.remove(&offer_id).unwrap();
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
