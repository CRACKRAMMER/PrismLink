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
}

/// Compute parity shard count `M` from `K` data shards and `fec_ratio_permille` (e.g., 100 = 10%).
pub fn compute_parity_shards(data_shards: usize, fec_ratio_permille: u16) -> usize {
    if data_shards == 0 || fec_ratio_permille == 0 {
        return 0;
    }
    let raw = (data_shards * usize::from(fec_ratio_permille)).div_ceil(1000);
    raw.clamp(1, 255usize.saturating_sub(data_shards))
}

/// Chunked GF(2^8) RS-FEC encoder for video frames (strictly runs on plaintext *before* AEAD).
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
        // Balance payload evenly across sub-blocks so large 4K IDR frames never end with a
        // tiny fragile tail block having too few parity shards.
        let balanced_chunk_len = frame_payload.len().div_ceil(num_blocks);
        let chunks: Vec<&[u8]> = frame_payload.chunks(balanced_chunk_len).collect();
        let block_count = chunks.len() as u8;
        let mut out_shards = Vec::new();

        for (block_idx, chunk) in chunks.iter().enumerate() {
            let total_with_prefix = BLOCK_LEN_PREFIX_BYTES + chunk.len();
            let k = total_with_prefix.div_ceil(shard_size);
            let m = compute_parity_shards(k, fec_ratio_permille);

            // Build K equal-sized padded data shards with 4B length prefix in shard 0.
            let mut block_buf = vec![0u8; k * shard_size];
            block_buf[0..4].copy_from_slice(&(chunk.len() as u32).to_be_bytes());
            block_buf[4..4 + chunk.len()].copy_from_slice(chunk);

            let mut base_flags = 0u8;
            if is_idr {
                base_flags |= video_flags::IS_IDR;
            }
            if has_codec_config && block_idx == 0 {
                base_flags |= video_flags::HAS_CODEC_CONFIG;
            }

            let data_shards: Vec<Vec<u8>> = block_buf
                .chunks_exact(shard_size)
                .map(|s| s.to_vec())
                .collect();

            for (idx, shard) in data_shards.iter().enumerate() {
                let mut flags = base_flags;
                let is_last_block = block_idx + 1 == chunks.len();
                if is_last_block && m == 0 && idx + 1 == k {
                    flags |= video_flags::FRAME_END;
                }
                out_shards.push(VideoFecShard {
                    header: VideoInnerHeader {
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
                    payload: shard.clone(),
                });
            }

            if m > 0 {
                let mut encoder = ReedSolomonEncoder::new(k, m, shard_size)
                    .map_err(|e| ProtocolError::FecError(e.to_string()))?;
                for shard in &data_shards {
                    encoder
                        .add_original_shard(shard)
                        .map_err(|e| ProtocolError::FecError(e.to_string()))?;
                }
                let encoded = encoder
                    .encode()
                    .map_err(|e| ProtocolError::FecError(e.to_string()))?;
                for (p_idx, parity) in encoded.recovery_iter().enumerate() {
                    let mut flags = base_flags | video_flags::IS_PARITY;
                    let is_last_block = block_idx + 1 == chunks.len();
                    if is_last_block && p_idx + 1 == m {
                        flags |= video_flags::FRAME_END;
                    }
                    out_shards.push(VideoFecShard {
                        header: VideoInnerHeader {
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
                        payload: parity.to_vec(),
                    });
                }
            }
        }

        Ok(out_shards)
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

    fn insert(&mut self, shard_idx: usize, data: Vec<u8>) -> Result<bool, ProtocolError> {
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
                self.original[shard_idx] = Some(data);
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
                self.recovery[p_idx] = Some(data);
                self.received_recovery += 1;
            }
        }

        if self.received_original == self.k {
            let raw = self.extract_unpadded(&self.original)?;
            self.completed = Some((raw, 0));
            return Ok(true);
        }

        if self.received_original + self.received_recovery >= self.k && self.m > 0 {
            let mut decoder = ReedSolomonDecoder::new(self.k, self.m, self.shard_size)
                .map_err(|e| ProtocolError::FecError(e.to_string()))?;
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
        let mut concat = Vec::with_capacity(self.k * self.shard_size);
        for shard in shards {
            let bytes = shard
                .as_ref()
                .ok_or_else(|| ProtocolError::FecError("missing shard after recovery".into()))?;
            concat.extend_from_slice(bytes);
        }
        if concat.len() < BLOCK_LEN_PREFIX_BYTES {
            return Err(ProtocolError::FecError(
                "sub-block shorter than 4B length prefix".into(),
            ));
        }
        let unpadded_len = u32::from_be_bytes(concat[0..4].try_into().unwrap()) as usize;
        if BLOCK_LEN_PREFIX_BYTES + unpadded_len > concat.len() {
            return Err(ProtocolError::FecError(format!(
                "corrupted sub-block length prefix {unpadded_len} > available {}",
                concat.len() - BLOCK_LEN_PREFIX_BYTES
            )));
        }
        Ok(concat[BLOCK_LEN_PREFIX_BYTES..BLOCK_LEN_PREFIX_BYTES + unpadded_len].to_vec())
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

/// Stateful per-stream video RS-FEC reassembler.
///
/// Caller MUST only feed shards that have already passed anti-replay + AES-128-GCM verification.
pub struct VideoFrameFecDecoder {
    max_active_frames: usize,
    last_completed_frame_id: Option<u32>,
    active_frames: BTreeMap<u32, FrameAssemblyState>,
}

impl VideoFrameFecDecoder {
    pub fn new(max_active_frames: usize) -> Self {
        Self {
            max_active_frames: max_active_frames.max(2),
            last_completed_frame_id: None,
            active_frames: BTreeMap::new(),
        }
    }

    /// Ingest an authenticated `VideoFecShard`. Returns `Ok(Some(frame))` once all FEC sub-blocks complete.
    pub fn ingest_verified_shard(
        &mut self,
        shard: VideoFecShard,
    ) -> Result<Option<ReassembledVideoFrame>, ProtocolError> {
        let h = shard.header;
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
        let shard_size = shard.payload.len();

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

        let now_done = block.insert(usize::from(h.shard_idx), shard.payload)?;
        if !was_done && now_done {
            entry.completed_blocks += 1;
        }

        if entry.completed_blocks == entry.block_count {
            let state = self.active_frames.remove(&h.frame_id).unwrap();
            let mut full_payload = Vec::new();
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
            self.active_frames.retain(|&id, _| id > h.frame_id);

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
            }
        }

        Ok(None)
    }
}
