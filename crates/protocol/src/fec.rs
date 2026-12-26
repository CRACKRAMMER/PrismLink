use std::collections::BTreeMap;

use reed_solomon_simd::{ReedSolomonDecoder, ReedSolomonEncoder};

use crate::packet::{VIDEO_INNER_HEADER_LEN, VideoInnerHeader, video_flags};
use crate::{ChannelId, LinkProfile, ProtocolError};

/// Maximum data shards per RS-FEC sub-block (stays comfortably within GF(2^8) K + M <= 255).
pub const MAX_DATA_SHARDS_PER_BLOCK: usize = 48;
/// Prefix inside each FEC sub-block plaintext storing exact unpadded sub-block length.
const BLOCK_LEN_PREFIX_BYTES: usize = 4;
/// Maximum number of flat RX sub-block slabs kept in the decoder reuse pool.
const MAX_POOLED_RX_SLABS: usize = 16;
/// Maximum retained capacity per pooled slab (caps steady-state memory after an abnormally huge IDR).
const MAX_POOLED_SLAB_CAP_BYTES: usize = 2 * 1024 * 1024;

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
    /// Flat contiguous slab of `(k + m) * shard_size` bytes:
    /// `[0..k*shard_size)` holds original shards; `[k*shard_size..(k+m)*shard_size)` holds parity.
    /// Zero per-shard heap allocations!
    slab: Vec<u8>,
    /// Inline 512-bit presence bitmap (covers all possible `u8 + u8` shard indices up to 510).
    present: [u64; 8],
    received_original: usize,
    received_recovery: usize,
    completed: bool,
    unpadded_len: usize,
    recovered_count: usize,
}

impl SubBlockState {
    fn new(
        k: usize,
        m: usize,
        shard_size: usize,
        pool: &mut Vec<Vec<u8>>,
    ) -> Result<Self, ProtocolError> {
        let total_shards = k
            .checked_add(m)
            .ok_or_else(|| ProtocolError::FecError("sub-block shard count overflow".into()))?;
        if total_shards > 512 {
            return Err(ProtocolError::FecError(format!(
                "sub-block total shards {total_shards} exceeds 512"
            )));
        }
        let slab_bytes = total_shards
            .checked_mul(shard_size)
            .ok_or_else(|| ProtocolError::FecError("sub-block slab size overflow".into()))?;
        let mut slab = pool.pop().unwrap_or_default();
        if slab.len() < slab_bytes {
            slab.resize(slab_bytes, 0);
        } else {
            slab.truncate(slab_bytes);
        }
        Ok(Self {
            k,
            m,
            shard_size,
            slab,
            present: [0u64; 8],
            received_original: 0,
            received_recovery: 0,
            completed: false,
            unpadded_len: 0,
            recovered_count: 0,
        })
    }

    #[inline]
    fn has_shard(&self, idx: usize) -> bool {
        (self.present[idx >> 6] & (1u64 << (idx & 63))) != 0
    }

    #[inline]
    fn set_shard(&mut self, idx: usize) {
        self.present[idx >> 6] |= 1u64 << (idx & 63);
    }

    #[inline]
    fn shard_slice(&self, idx: usize) -> &[u8] {
        let off = idx * self.shard_size;
        &self.slab[off..off + self.shard_size]
    }

    #[inline]
    fn shard_slice_mut(&mut self, idx: usize) -> &mut [u8] {
        let off = idx * self.shard_size;
        &mut self.slab[off..off + self.shard_size]
    }

    fn validate_unpadded_len(&self) -> Result<usize, ProtocolError> {
        let total_cap = self
            .k
            .checked_mul(self.shard_size)
            .ok_or_else(|| ProtocolError::FecError("sub-block size overflow".into()))?;
        if total_cap < BLOCK_LEN_PREFIX_BYTES || self.shard_size < BLOCK_LEN_PREFIX_BYTES {
            return Err(ProtocolError::FecError(
                "sub-block shorter than 4B length prefix".into(),
            ));
        }
        let unpadded_len = u32::from_be_bytes(self.slab[0..4].try_into().unwrap()) as usize;
        let max_avail = total_cap - BLOCK_LEN_PREFIX_BYTES;
        if unpadded_len > max_avail {
            return Err(ProtocolError::FecError(format!(
                "corrupted sub-block length prefix {unpadded_len} > available {max_avail}"
            )));
        }
        Ok(unpadded_len)
    }

    fn insert(
        &mut self,
        shard_idx: usize,
        data: &[u8],
        rs_decoder_slot: &mut Option<ReedSolomonDecoder>,
    ) -> Result<bool, ProtocolError> {
        if self.completed {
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
            if !self.has_shard(shard_idx) {
                self.shard_slice_mut(shard_idx).copy_from_slice(data);
                self.set_shard(shard_idx);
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
            if !self.has_shard(shard_idx) {
                self.shard_slice_mut(shard_idx).copy_from_slice(data);
                self.set_shard(shard_idx);
                self.received_recovery += 1;
            }
        }

        if self.received_original == self.k {
            self.unpadded_len = self.validate_unpadded_len()?;
            self.recovered_count = 0;
            self.completed = true;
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
            for idx in 0..self.k {
                if self.has_shard(idx) {
                    decoder
                        .add_original_shard(idx, self.shard_slice(idx))
                        .map_err(|e| ProtocolError::FecError(e.to_string()))?;
                }
            }
            for p_idx in 0..self.m {
                let abs_idx = self.k + p_idx;
                if self.has_shard(abs_idx) {
                    decoder
                        .add_recovery_shard(p_idx, self.shard_slice(abs_idx))
                        .map_err(|e| ProtocolError::FecError(e.to_string()))?;
                }
            }
            let result = decoder
                .decode()
                .map_err(|e| ProtocolError::FecError(e.to_string()))?;

            let mut recovered_count = 0usize;
            for (idx, restored) in result.restored_original_iter() {
                if idx < self.k && !self.has_shard(idx) {
                    self.shard_slice_mut(idx).copy_from_slice(restored);
                    self.set_shard(idx);
                    recovered_count += 1;
                }
            }
            self.unpadded_len = self.validate_unpadded_len()?;
            self.recovered_count = recovered_count;
            self.completed = true;
            return Ok(true);
        }

        Ok(false)
    }

    #[inline]
    fn unpadded_payload(&self) -> &[u8] {
        &self.slab[BLOCK_LEN_PREFIX_BYTES..BLOCK_LEN_PREFIX_BYTES + self.unpadded_len]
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

/// Stateful per-stream video RS-FEC reassembler with reusable SIMD `ReedSolomonDecoder`
/// and pooled contiguous flat sub-block slabs (zero per-shard heap allocations, single frame copy).
///
/// Caller MUST only feed shards that have already passed anti-replay + AES-128-GCM verification.
pub struct VideoFrameFecDecoder {
    max_active_frames: usize,
    last_completed_frame_id: Option<u32>,
    active_frames: BTreeMap<u32, FrameAssemblyState>,
    rs_decoder: Option<ReedSolomonDecoder>,
    slab_pool: Vec<Vec<u8>>,
    dropped_incomplete_frames: u64,
}

impl VideoFrameFecDecoder {
    pub fn new(max_active_frames: usize) -> Self {
        Self {
            max_active_frames: max_active_frames.max(2),
            last_completed_frame_id: None,
            active_frames: BTreeMap::new(),
            rs_decoder: None,
            slab_pool: Vec::with_capacity(MAX_POOLED_RX_SLABS),
            dropped_incomplete_frames: 0,
        }
    }

    fn recycle_frame_slabs(pool: &mut Vec<Vec<u8>>, state: FrameAssemblyState) {
        for block in state.blocks.into_iter().flatten() {
            let mut slab = block.slab;
            if pool.len() < MAX_POOLED_RX_SLABS && slab.capacity() <= MAX_POOLED_SLAB_CAP_BYTES {
                slab.clear();
                pool.push(slab);
            }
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
        let was_done = slot.as_ref().is_some_and(|b| b.completed);
        if slot.is_none() {
            *slot = Some(SubBlockState::new(k, m, shard_size, &mut self.slab_pool)?);
        }
        let block = slot.as_mut().unwrap();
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
                .filter_map(|b| {
                    b.as_ref()
                        .filter(|sb| sb.completed)
                        .map(|sb| sb.unpadded_len)
                })
                .sum();
            let mut full_payload = Vec::with_capacity(total_bytes);
            let mut recovered_total = 0usize;
            for b in &state.blocks {
                let sb = b.as_ref().filter(|sb| sb.completed).ok_or_else(|| {
                    ProtocolError::FecError("incomplete sub-block on finish".into())
                })?;
                full_payload.extend_from_slice(sb.unpadded_payload());
                recovered_total += sb.recovered_count;
            }
            let timestamp_us = state.timestamp_us;
            let stream_id = state.stream_id;
            let is_idr = state.is_idr;
            let has_codec_config = state.has_codec_config;
            Self::recycle_frame_slabs(&mut self.slab_pool, state);

            self.last_completed_frame_id = Some(h.frame_id);
            // Evict any older incomplete frames — never stall on expired video frames!
            let expired_ids: Vec<u32> = self
                .active_frames
                .keys()
                .copied()
                .take_while(|&id| id <= h.frame_id)
                .collect();
            for id in expired_ids {
                if let Some(evicted) = self.active_frames.remove(&id) {
                    Self::recycle_frame_slabs(&mut self.slab_pool, evicted);
                    self.dropped_incomplete_frames += 1;
                }
            }

            return Ok(Some(ReassembledVideoFrame {
                frame_id: h.frame_id,
                timestamp_us,
                stream_id,
                is_idr,
                has_codec_config,
                payload: full_payload,
                fec_recovered_shards: recovered_total,
            }));
        }

        // Bound active frame queue so old incomplete frames are evicted promptly.
        while self.active_frames.len() > self.max_active_frames {
            if let Some(&oldest_id) = self.active_frames.keys().next()
                && let Some(evicted) = self.active_frames.remove(&oldest_id)
            {
                Self::recycle_frame_slabs(&mut self.slab_pool, evicted);
                self.dropped_incomplete_frames += 1;
            }
        }

        Ok(None)
    }
}

#[cfg(test)]
mod flat_slab_tests {
    use super::*;

    #[test]
    fn flat_slab_decoder_recovers_out_of_order_loss_and_reuses_slabs() {
        let profile = LinkProfile::tailscale_p2p();
        let mut encoder = StatefulFecEncoder::new();
        let mut decoder = VideoFrameFecDecoder::new(4);

        // Multi-block payload (~120 KB) so we exercise >1 FEC sub-block and flat slab reuse.
        let payload_len = 120_000usize;
        for frame_id in 1u32..=6u32 {
            let expected: Vec<u8> = (0..payload_len)
                .map(|i| ((i.wrapping_mul(31) ^ (frame_id as usize * 17)) & 0xFF) as u8)
                .collect();

            let mut shards: Vec<(VideoInnerHeader, Vec<u8>)> = Vec::new();
            encoder
                .encode_frame_with_sink(
                    frame_id,
                    u64::from(frame_id) * 16_666,
                    0,
                    frame_id == 1,
                    frame_id == 1,
                    &expected,
                    &profile,
                    200, // 20% parity
                    |h, slice| {
                        shards.push((h, slice.to_vec()));
                        Ok(())
                    },
                )
                .unwrap();
            assert!(shards.len() > 20);

            // Drop the first 2 original shards of each sub-block and reverse delivery order + inject duplicates.
            let mut delivered: Vec<(VideoInnerHeader, Vec<u8>)> = shards
                .into_iter()
                .filter(|(h, _)| h.shard_idx >= 2)
                .collect();
            delivered.reverse();
            if let Some(dup) = delivered.first().cloned() {
                delivered.push(dup);
            }

            let mut out = None;
            for (h, bytes) in delivered {
                if let Some(frame) = decoder.ingest_verified_parts(h, &bytes).unwrap() {
                    out = Some(frame);
                }
            }
            let frame = out.expect("RS-FEC must recover dropped original shards");
            assert_eq!(frame.frame_id, frame_id);
            assert_eq!(frame.payload, expected);
            assert!(frame.fec_recovered_shards >= 2);
        }

        // Verify slabs were recycled into the pool instead of allocating unboundedly.
        assert!(!decoder.slab_pool.is_empty());
        assert!(decoder.slab_pool.len() <= MAX_POOLED_RX_SLABS);
    }
}
