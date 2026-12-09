use std::collections::BTreeMap;

use reed_solomon_simd::{ReedSolomonDecoder, ReedSolomonEncoder};

use crate::packet::{VIDEO_INNER_HEADER_LEN, VideoInnerHeader, video_flags};
use crate::{ChannelId, LinkProfile, ProtocolError};

/// Maximum data shards per RS-FEC sub-block (stays comfortably within GF(2^8) K + M <= 255).
pub const MAX_DATA_SHARDS_PER_BLOCK: usize = 48;
/// Prefix inside each FEC sub-block plaintext storing exact unpadded sub-block length.
const BLOCK_LEN_PREFIX_BYTES: usize = 4;

/// A single plaintext video FEC shard ready for independent per-packet AEAD encryption
/// (strict FEC-then-Encrypt pipeline).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFecShard {
    pub header: VideoInnerHeader,
    /// Exact shard bytes (aligned to `profile.video_shard_bytes` for RS-FEC math).
    pub payload: Vec<u8>,
}

impl VideoFecShard {
    /// Serialize `[24B VideoInnerHeader | shard_payload]` for AES-128-GCM encryption.
    pub fn encode_inner_plaintext(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(VIDEO_INNER_HEADER_LEN + self.payload.len());
        out.extend_from_slice(&self.header.encode());
        out.extend_from_slice(&self.payload);
        out
    }

    /// Parse `[24B VideoInnerHeader | shard_payload]` *after* AES-128-GCM verification.
    pub fn decode_inner_plaintext(bytes: &[u8]) -> Result<Self, ProtocolError> {
        let header = VideoInnerHeader::decode(bytes)?;
        if header.channel_id != ChannelId::VideoDown {
            return Err(ProtocolError::InvalidPayload(format!(
                "expected VideoDown channel, got {:?}",
                header.channel_id
            )));
        }
        let payload = bytes[VIDEO_INNER_HEADER_LEN..].to_vec();
        if payload.len() != usize::from(header.payload_len) {
            return Err(ProtocolError::InvalidPayload(format!(
                "video shard payload_len mismatch: header={}, actual={}",
                header.payload_len,
                payload.len()
            )));
        }
        Ok(Self { header, payload })
    }

    /// Zero-copy header + payload slice parse *after* AES-128-GCM verification.
    pub fn decode_inner_parts(bytes: &[u8]) -> Result<(VideoInnerHeader, &[u8]), ProtocolError> {
        let header = VideoInnerHeader::decode(bytes)?;
        if header.channel_id != ChannelId::VideoDown {
            return Err(ProtocolError::InvalidPayload(format!(
                "expected VideoDown channel, got {:?}",
                header.channel_id
            )));
        }
        let payload = &bytes[VIDEO_INNER_HEADER_LEN..];
        if payload.len() != usize::from(header.payload_len) {
            return Err(ProtocolError::InvalidPayload(format!(
                "video shard payload_len mismatch: header={}, actual={}",
                header.payload_len,
                payload.len()
            )));
        }
        Ok((header, payload))
    }
}

/// Compute parity shard count `M` from `K` data shards and `fec_ratio_permille` (e.g., 100 = 10%).
pub fn compute_parity_shards(data_shards: usize, fec_ratio_permille: u16) -> usize {
    if data_shards == 0 || fec_ratio_permille == 0 {
        return 0;
    }
    let raw = (data_shards * usize::from(fec_ratio_permille)).div_ceil(1000);
    raw.clamp(1, 255usize.saturating_sub(data_shards))
}

/// Reusable stateful RS-FEC encoder that persists its `ReedSolomonEncoder` SIMD workspace and
/// padded block slab across frames, eliminating per-frame / per-shard heap churn on the TX hot path.
#[derive(Default)]
pub struct StatefulFecEncoder {
    rs: Option<ReedSolomonEncoder>,
    block_buf: Vec<u8>,
}

impl StatefulFecEncoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Encode a compressed frame into balanced RS-FEC sub-blocks and emit each `(VideoInnerHeader, &[u8])`
    /// shard directly into `emit` without per-shard `Vec<u8>` allocations.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_frame_with_sink<F>(
        &mut self,
        frame_id: u32,
        timestamp_us: u64,
        stream_id: u8,
        is_idr: bool,
        has_codec_config: bool,
        frame_payload: &[u8],
        profile: &LinkProfile,
        fec_ratio_permille: u16,
        mut emit: F,
    ) -> Result<usize, ProtocolError>
    where
        F: FnMut(VideoInnerHeader, &[u8]) -> Result<(), ProtocolError>,
    {
        if frame_payload.is_empty() {
            return Err(ProtocolError::InvalidPayload(
                "cannot encode empty video frame".into(),
            ));
        }
        if !profile.is_valid() {
            return Err(ProtocolError::InvalidPayload(
                "invalid link profile shard/MTU invariants".into(),
            ));
        }

        let shard_size = profile.video_shard_bytes;
        let max_block_plaintext = MAX_DATA_SHARDS_PER_BLOCK * shard_size - BLOCK_LEN_PREFIX_BYTES;
        let num_blocks = frame_payload.len().div_ceil(max_block_plaintext);
        if num_blocks > usize::from(u8::MAX) {
            return Err(ProtocolError::FecError(format!(
                "video frame requires {num_blocks} FEC sub-blocks, exceeding u8::MAX"
            )));
        }

        let balanced_chunk_len = frame_payload.len().div_ceil(num_blocks);
        let block_count = frame_payload.chunks(balanced_chunk_len).len() as u8;
        let mut emitted = 0usize;

        for (block_idx, chunk) in frame_payload.chunks(balanced_chunk_len).enumerate() {
            let total_with_prefix = BLOCK_LEN_PREFIX_BYTES + chunk.len();
            let k = total_with_prefix.div_ceil(shard_size);
            let m = compute_parity_shards(k, fec_ratio_permille);
            let block_bytes = k * shard_size;

            // Reuse flat block slab across frames; zero only the trailing padding tail.
            if self.block_buf.len() < block_bytes {
                self.block_buf.resize(block_bytes, 0);
            }
            let slab = &mut self.block_buf[..block_bytes];
            slab[0..4].copy_from_slice(&(chunk.len() as u32).to_be_bytes());
            slab[4..4 + chunk.len()].copy_from_slice(chunk);
            if total_with_prefix < block_bytes {
                slab[total_with_prefix..block_bytes].fill(0);
            }

            let mut base_flags = 0u8;
            if is_idr {
                base_flags |= video_flags::IS_IDR;
            }
            if has_codec_config && block_idx == 0 {
                base_flags |= video_flags::HAS_CODEC_CONFIG;
            }
            let is_last_block = block_idx + 1 == usize::from(block_count);

            for (idx, shard_slice) in slab.chunks_exact(shard_size).enumerate() {
                let mut flags = base_flags;
                if is_last_block && m == 0 && idx + 1 == k {
                    flags |= video_flags::FRAME_END;
                }
                emit(
                    VideoInnerHeader {
                        channel_id: ChannelId::VideoDown,
                        media_flags: flags,
                        stream_id,
                        fec_block_idx: block_idx as u8,
                        frame_id,
                        timestamp_us,
                        fec_block_count: block_count,
                        shard_idx: idx as u8,
                        data_shards: k as u8,
                        parity_shards: m as u8,
                        payload_len: shard_size as u16,
                        reserved: 0,
                    },
                    shard_slice,
                )?;
                emitted += 1;
            }

            if m > 0 {
                let encoder = match &mut self.rs {
                    Some(existing) => {
                        existing
                            .reset(k, m, shard_size)
                            .map_err(|e| ProtocolError::FecError(e.to_string()))?;
                        existing
                    }
                    None => self.rs.insert(
                        ReedSolomonEncoder::new(k, m, shard_size)
                            .map_err(|e| ProtocolError::FecError(e.to_string()))?,
                    ),
                };
                for shard_slice in slab.chunks_exact(shard_size) {
                    encoder
                        .add_original_shard(shard_slice)
                        .map_err(|e| ProtocolError::FecError(e.to_string()))?;
                }
                let encoded = encoder
                    .encode()
                    .map_err(|e| ProtocolError::FecError(e.to_string()))?;
                for (p_idx, parity) in encoded.recovery_iter().enumerate() {
                    let mut flags = base_flags | video_flags::IS_PARITY;
                    if is_last_block && p_idx + 1 == m {
                        flags |= video_flags::FRAME_END;
                    }
                    emit(
                        VideoInnerHeader {
                            channel_id: ChannelId::VideoDown,
                            media_flags: flags,
                            stream_id,
                            fec_block_idx: block_idx as u8,
                            frame_id,
                            timestamp_us,
                            fec_block_count: block_count,
                            shard_idx: (k + p_idx) as u8,
                            data_shards: k as u8,
                            parity_shards: m as u8,
                            payload_len: shard_size as u16,
                            reserved: 0,
                        },
                        parity,
                    )?;
                    emitted += 1;
                }
            }
        }

        Ok(emitted)
    }

    /// Convenience helper collecting shards into a `Vec<VideoFecShard>` while still reusing SIMD workspaces.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_frame_vec(
        &mut self,
        frame_id: u32,
        timestamp_us: u64,
        stream_id: u8,
        is_idr: bool,
        has_codec_config: bool,
        frame_payload: &[u8],
        profile: &LinkProfile,
        fec_ratio_permille: u16,
    ) -> Result<Vec<VideoFecShard>, ProtocolError> {
        let est = (frame_payload.len() / profile.video_shard_bytes.max(1)) + 8;
        let mut out = Vec::with_capacity(est);
        self.encode_frame_with_sink(
            frame_id,
            timestamp_us,
            stream_id,
            is_idr,
            has_codec_config,
            frame_payload,
            profile,
            fec_ratio_permille,
            |header, payload| {
                out.push(VideoFecShard {
                    header,
                    payload: payload.to_vec(),
                });
                Ok(())
            },
        )?;
        Ok(out)
    }
}

/// Stateless convenience wrapper for chunked GF(2^8) RS-FEC video encoding.
pub struct VideoFrameFecEncoder;

impl VideoFrameFecEncoder {
    #[allow(clippy::too_many_arguments)]
    pub fn encode_frame(
        frame_id: u32,
        timestamp_us: u64,
        stream_id: u8,
        is_idr: bool,
        has_codec_config: bool,
        frame_payload: &[u8],
        profile: &LinkProfile,
        fec_ratio_permille: u16,
    ) -> Result<Vec<VideoFecShard>, ProtocolError> {
        let mut enc = StatefulFecEncoder::new();
        enc.encode_frame_vec(
            frame_id,
            timestamp_us,
            stream_id,
            is_idr,
            has_codec_config,
            frame_payload,
            profile,
            fec_ratio_permille,
        )
    }
}

/// Completed, reassembled video frame emitted by `VideoFrameFecDecoder`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReassembledVideoFrame {
    pub frame_id: u32,
    pub timestamp_us: u64,
    pub stream_id: u8,
    pub is_idr: bool,
    pub has_codec_config: bool,
    pub payload: Vec<u8>,
    pub fec_recovered_shards: usize,
}

struct SubBlockState {
    k: usize,
    m: usize,
    shard_size: usize,
    original: Vec<Option<Vec<u8>>>,
    recovery: Vec<Option<Vec<u8>>>,
    received_original: usize,
    received_recovery: usize,
    completed: Option<(Vec<u8>, usize)>,
}

impl SubBlockState {
    fn new(k: usize, m: usize, shard_size: usize) -> Self {
        Self {
            k,
            m,
            shard_size,
            original: vec![None; k],
            recovery: vec![None; m],
            received_original: 0,
            received_recovery: 0,
            completed: None,
        }
    }

    fn insert(
        &mut self,
        shard_idx: usize,
        data: &[u8],
        rs_decoder_slot: &mut Option<ReedSolomonDecoder>,
    ) -> Result<bool, ProtocolError> {
        if self.completed.is_some() {
            return Ok(true);
        }
        if data.len() != self.shard_size {
            return Err(ProtocolError::FecError(format!(
                "shard size mismatch: expected {}, got {}",
                self.shard_size,
                data.len()
            )));
        }

        if shard_idx < self.k {
            if self.original[shard_idx].is_none() {
                self.original[shard_idx] = Some(data.to_vec());
                self.received_original += 1;
            }
        } else {
            let p_idx = shard_idx - self.k;
            if p_idx >= self.m {
                return Err(ProtocolError::FecError(format!(
                    "parity shard index {p_idx} out of bounds (m={})",
                    self.m
                )));
            }
            if self.recovery[p_idx].is_none() {
                self.recovery[p_idx] = Some(data.to_vec());
                self.received_recovery += 1;
            }
        }

        if self.received_original == self.k {
            let raw = self.extract_unpadded(&self.original)?;
            self.completed = Some((raw, 0));
            return Ok(true);
        }

        if self.received_original + self.received_recovery >= self.k && self.m > 0 {
            let decoder = match rs_decoder_slot {
                Some(existing) => {
                    existing
                        .reset(self.k, self.m, self.shard_size)
                        .map_err(|e| ProtocolError::FecError(e.to_string()))?;
                    existing
                }
                None => rs_decoder_slot.insert(
                    ReedSolomonDecoder::new(self.k, self.m, self.shard_size)
                        .map_err(|e| ProtocolError::FecError(e.to_string()))?,
                ),
            };
            for (idx, shard) in self.original.iter().enumerate() {
                if let Some(bytes) = shard {
                    decoder
                        .add_original_shard(idx, bytes)
                        .map_err(|e| ProtocolError::FecError(e.to_string()))?;
                }
            }
            for (p_idx, shard) in self.recovery.iter().enumerate() {
                if let Some(bytes) = shard {
                    decoder
                        .add_recovery_shard(p_idx, bytes)
                        .map_err(|e| ProtocolError::FecError(e.to_string()))?;
                }
            }
            let result = decoder
                .decode()
                .map_err(|e| ProtocolError::FecError(e.to_string()))?;

            let mut recovered_count = 0usize;
            for (idx, restored) in result.restored_original_iter() {
                if self.original[idx].is_none() {
                    self.original[idx] = Some(restored.to_vec());
                    recovered_count += 1;
                }
            }
            let raw = self.extract_unpadded(&self.original)?;
            self.completed = Some((raw, recovered_count));
            return Ok(true);
        }

        Ok(false)
    }

    fn extract_unpadded(&self, shards: &[Option<Vec<u8>>]) -> Result<Vec<u8>, ProtocolError> {
        let total_cap = self
            .k
            .checked_mul(self.shard_size)
            .ok_or_else(|| ProtocolError::FecError("sub-block size overflow".into()))?;
        if total_cap < BLOCK_LEN_PREFIX_BYTES {
            return Err(ProtocolError::FecError(
                "sub-block shorter than 4B length prefix".into(),
            ));
        }

        let first = shards[0]
            .as_ref()
            .ok_or_else(|| ProtocolError::FecError("missing shard 0 after recovery".into()))?;
        if first.len() < BLOCK_LEN_PREFIX_BYTES {
            return Err(ProtocolError::FecError(
                "shard 0 shorter than 4B length prefix".into(),
            ));
        }
        let unpadded_len = u32::from_be_bytes(first[0..4].try_into().unwrap()) as usize;
        let max_avail = total_cap - BLOCK_LEN_PREFIX_BYTES;
        // Overflow-safe check on both 32-bit and 64-bit targets (fixes M-5).
        if unpadded_len > max_avail {
            return Err(ProtocolError::FecError(format!(
                "corrupted sub-block length prefix {unpadded_len} > available {max_avail}"
            )));
        }

        let mut out = Vec::with_capacity(unpadded_len);
        let mut remaining = unpadded_len;
        for (idx, shard) in shards.iter().enumerate() {
            if remaining == 0 {
                break;
            }
            let bytes = shard
                .as_ref()
                .ok_or_else(|| ProtocolError::FecError("missing shard after recovery".into()))?;
            let slice = if idx == 0 {
                &bytes[BLOCK_LEN_PREFIX_BYTES..]
            } else {
                &bytes[..]
            };
            let take = remaining.min(slice.len());
            out.extend_from_slice(&slice[..take]);
            remaining -= take;
        }
        if remaining != 0 {
            return Err(ProtocolError::FecError(
                "truncated sub-block shard data".into(),
            ));
        }
        Ok(out)
    }
}

struct FrameAssemblyState {
    timestamp_us: u64,
    stream_id: u8,
    is_idr: bool,
    has_codec_config: bool,
    block_count: usize,
    blocks: Vec<Option<SubBlockState>>,
    completed_blocks: usize,
}

/// Stateful per-stream video RS-FEC reassembler with reusable SIMD `ReedSolomonDecoder`.
///
/// Caller MUST only feed shards that have already passed anti-replay + AES-128-GCM verification.
pub struct VideoFrameFecDecoder {
    max_active_frames: usize,
    last_completed_frame_id: Option<u32>,
    active_frames: BTreeMap<u32, FrameAssemblyState>,
    rs_decoder: Option<ReedSolomonDecoder>,
    dropped_incomplete_frames: u64,
}

impl VideoFrameFecDecoder {
    pub fn new(max_active_frames: usize) -> Self {
        Self {
            max_active_frames: max_active_frames.max(2),
            last_completed_frame_id: None,
            active_frames: BTreeMap::new(),
            rs_decoder: None,
            dropped_incomplete_frames: 0,
        }
    }

    /// Current count of incomplete frames evicted/dropped since the last `take_*` call.
    pub fn dropped_incomplete_frames(&self) -> u64 {
        self.dropped_incomplete_frames
    }

    /// Take and reset count of incomplete frames evicted/dropped since last check (for ABR telemetry).
    pub fn take_dropped_incomplete_frames(&mut self) -> u64 {
        std::mem::take(&mut self.dropped_incomplete_frames)
    }

    /// Ingest an authenticated `VideoFecShard`. Returns `Ok(Some(frame))` once all FEC sub-blocks complete.
    pub fn ingest_verified_shard(
        &mut self,
        shard: VideoFecShard,
    ) -> Result<Option<ReassembledVideoFrame>, ProtocolError> {
        self.ingest_verified_parts(shard.header, &shard.payload)
    }

    /// Zero-copy shard ingestion from a decoded `(VideoInnerHeader, &[u8])` slice.
    pub fn ingest_verified_parts(
        &mut self,
        h: VideoInnerHeader,
        payload: &[u8],
    ) -> Result<Option<ReassembledVideoFrame>, ProtocolError> {
        if h.fec_block_count == 0 || h.data_shards == 0 || h.fec_block_idx >= h.fec_block_count {
            return Err(ProtocolError::FecError(
                "invalid FEC header metadata".into(),
            ));
        }

        // Never resurrect or buffer expired frames older than an already emitted frame.
        if let Some(last_id) = self.last_completed_frame_id
            && h.frame_id <= last_id
        {
            return Ok(None);
        }

        let block_count = usize::from(h.fec_block_count);
        let block_idx = usize::from(h.fec_block_idx);
        let k = usize::from(h.data_shards);
        let m = usize::from(h.parity_shards);
        let shard_size = payload.len();

        let entry = self
            .active_frames
            .entry(h.frame_id)
            .or_insert_with(|| FrameAssemblyState {
                timestamp_us: h.timestamp_us,
                stream_id: h.stream_id,
                is_idr: (h.media_flags & video_flags::IS_IDR) != 0,
                has_codec_config: (h.media_flags & video_flags::HAS_CODEC_CONFIG) != 0,
                block_count,
                blocks: (0..block_count).map(|_| None).collect(),
                completed_blocks: 0,
            });

        if entry.block_count != block_count {
            return Err(ProtocolError::FecError(
                "inconsistent fec_block_count for frame".into(),
            ));
        }
        if (h.media_flags & video_flags::HAS_CODEC_CONFIG) != 0 {
            entry.has_codec_config = true;
        }

        let slot = &mut entry.blocks[block_idx];
        let was_done = slot.as_ref().is_some_and(|b| b.completed.is_some());
        let block = slot.get_or_insert_with(|| SubBlockState::new(k, m, shard_size));
        if block.k != k || block.m != m || block.shard_size != shard_size {
            return Err(ProtocolError::FecError(
                "inconsistent sub-block geometry".into(),
            ));
        }

        let now_done = block.insert(usize::from(h.shard_idx), payload, &mut self.rs_decoder)?;
        if !was_done && now_done {
            entry.completed_blocks += 1;
        }

        if entry.completed_blocks == entry.block_count {
            let state = self.active_frames.remove(&h.frame_id).unwrap();
            let total_bytes: usize = state
                .blocks
                .iter()
                .filter_map(|b| b.as_ref()?.completed.as_ref().map(|(bytes, _)| bytes.len()))
                .sum();
            let mut full_payload = Vec::with_capacity(total_bytes);
            let mut recovered_total = 0usize;
            for b in state.blocks {
                let (bytes, rec) = b.and_then(|sb| sb.completed).ok_or_else(|| {
                    ProtocolError::FecError("incomplete sub-block on finish".into())
                })?;
                full_payload.extend_from_slice(&bytes);
                recovered_total += rec;
            }
            self.last_completed_frame_id = Some(h.frame_id);
            // Evict any older incomplete frames — never stall on expired video frames!
            let before = self.active_frames.len();
            self.active_frames.retain(|&id, _| id > h.frame_id);
            self.dropped_incomplete_frames += (before - self.active_frames.len()) as u64;

            return Ok(Some(ReassembledVideoFrame {
                frame_id: h.frame_id,
                timestamp_us: state.timestamp_us,
                stream_id: state.stream_id,
                is_idr: state.is_idr,
                has_codec_config: state.has_codec_config,
                payload: full_payload,
                fec_recovered_shards: recovered_total,
            }));
        }

        // Bound active frame queue so old incomplete frames are evicted promptly.
        while self.active_frames.len() > self.max_active_frames {
            if let Some(&oldest_id) = self.active_frames.keys().next() {
                self.active_frames.remove(&oldest_id);
                self.dropped_incomplete_frames += 1;
            }
        }

        Ok(None)
    }
}
