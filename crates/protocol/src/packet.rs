use bytes::{BufMut, Bytes, BytesMut};

use crate::{ChannelId, ProtocolError};

pub const PROTOCOL_VERSION: u8 = 1;

/// Cleartext authenticated outer UDP header (20 bytes, used in full as AES-128-GCM AAD).
pub const OUTER_HEADER_LEN: usize = 20;
/// AES-128-GCM authentication tag size (16 bytes).
pub const AEAD_TAG_LEN: usize = 16;
/// Common UDP overhead for all encrypted packets: 20B outer header + 16B GCM tag = 36B.
pub const COMMON_UDP_OVERHEAD: usize = OUTER_HEADER_LEN + AEAD_TAG_LEN;

/// Video RS-FEC channel inner header (24 bytes, encrypted). Total video overhead = 60B.
pub const VIDEO_INNER_HEADER_LEN: usize = 24;
pub const VIDEO_TOTAL_OVERHEAD: usize = COMMON_UDP_OVERHEAD + VIDEO_INNER_HEADER_LEN;

/// Lightweight inner headers (4–8B, encrypted) for audio, FPS high-freq input, discrete input & haptics.
pub const AUDIO_INNER_HEADER_LEN: usize = 8;
pub const HIGH_FREQ_INPUT_INNER_HEADER_LEN: usize = 8;
pub const DISCRETE_INPUT_INNER_HEADER_LEN: usize = 8;
pub const HAPTICS_INNER_HEADER_LEN: usize = 4;

/// Outer header flag bitmask constants.
pub mod outer_flags {
    pub const KEY_EPOCH: u16 = 1 << 0;
    pub const IS_FEC_PARITY: u16 = 1 << 1;
    pub const IS_KEYFRAME: u16 = 1 << 2;
    pub const END_OF_FRAME: u16 = 1 << 3;
    pub const PATH_MIGRATION: u16 = 1 << 4;
}

/// Video inner header flag bitmask constants.
pub mod video_flags {
    pub const IS_PARITY: u8 = 1 << 0;
    pub const IS_IDR: u8 = 1 << 1;
    pub const HAS_CODEC_CONFIG: u8 = 1 << 2;
    pub const FRAME_END: u8 = 1 << 3;
}

/// Audio inner header flag bitmask constants.
pub mod audio_flags {
    pub const IS_FEC_PARITY: u8 = 1 << 0;
    pub const DTX_SILENCE: u8 = 1 << 1;
    pub const FEC_GROUP_END: u8 = 1 << 2;
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UdpPacketType {
    /// AES-128-GCM encrypted media, input, audio, voice, or haptics datagram.
    EncryptedData = 0x10,
    /// Happy Eyeballs RTT & Path MTU DF-bit probe request (unencrypted probe).
    ProbePing = 0x20,
    /// Happy Eyeballs RTT & Path MTU probe reply.
    ProbePong = 0x21,
    /// Encrypted lightweight UDP NAT keepalive / path migration ping.
    EncryptedKeepalive = 0x30,
    /// Encrypted 8-byte path migration challenge sent by Host to validate a newly observed peer address.
    PathChallenge = 0x31,
    /// Encrypted 8-byte path migration response echoing the Host's challenge token.
    PathResponse = 0x32,
}

impl UdpPacketType {
    pub fn from_u8(v: u8) -> Result<Self, ProtocolError> {
        match v {
            0x10 => Ok(Self::EncryptedData),
            0x20 => Ok(Self::ProbePing),
            0x21 => Ok(Self::ProbePong),
            0x30 => Ok(Self::EncryptedKeepalive),
            0x31 => Ok(Self::PathChallenge),
            0x32 => Ok(Self::PathResponse),
            other => Err(ProtocolError::UnknownPacketType(other)),
        }
    }
}

/// 20-byte fixed cleartext UDP outer header (complete bytes serve as AES-128-GCM AAD).
///
/// ```text
/// [0]     version: u8
/// [1]     pkt_type: u8
/// [2..4]  flags: u16 (BE)
/// [4..12] session_id: u64 (BE)
/// [12..20] packet_seq: u64 (BE)
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OuterHeader {
    pub version: u8,
    pub pkt_type: UdpPacketType,
    pub flags: u16,
    pub session_id: u64,
    pub packet_seq: u64,
}

impl OuterHeader {
    pub fn new(pkt_type: UdpPacketType, flags: u16, session_id: u64, packet_seq: u64) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            pkt_type,
            flags,
            session_id,
            packet_seq,
        }
    }

    pub fn encode(&self) -> [u8; OUTER_HEADER_LEN] {
        let mut out = [0u8; OUTER_HEADER_LEN];
        out[0] = self.version;
        out[1] = self.pkt_type as u8;
        out[2..4].copy_from_slice(&self.flags.to_be_bytes());
        out[4..12].copy_from_slice(&self.session_id.to_be_bytes());
        out[12..20].copy_from_slice(&self.packet_seq.to_be_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < OUTER_HEADER_LEN {
            return Err(ProtocolError::Truncated {
                expected: OUTER_HEADER_LEN,
                actual: bytes.len(),
            });
        }
        let version = bytes[0];
        if version != PROTOCOL_VERSION {
            return Err(ProtocolError::UnsupportedVersion(version));
        }
        let pkt_type = UdpPacketType::from_u8(bytes[1])?;
        let flags = u16::from_be_bytes([bytes[2], bytes[3]]);
        let session_id = u64::from_be_bytes(bytes[4..12].try_into().unwrap());
        let packet_seq = u64::from_be_bytes(bytes[12..20].try_into().unwrap());
        Ok(Self {
            version,
            pkt_type,
            flags,
            session_id,
            packet_seq,
        })
    }
}

/// 24-byte encrypted inner header exclusively for the video RS-FEC channel (`ChannelId::VideoDown`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoInnerHeader {
    pub channel_id: ChannelId,
    pub media_flags: u8,
    pub stream_id: u8,
    pub fec_block_idx: u8,
    pub frame_id: u32,
    pub timestamp_us: u64,
    pub fec_block_count: u8,
    pub shard_idx: u8,
    pub data_shards: u8,
    pub parity_shards: u8,
    pub payload_len: u16,
    pub reserved: u16,
}

impl VideoInnerHeader {
    pub fn encode(&self) -> [u8; VIDEO_INNER_HEADER_LEN] {
        let mut out = [0u8; VIDEO_INNER_HEADER_LEN];
        out[0] = self.channel_id as u8;
        out[1] = self.media_flags;
        out[2] = self.stream_id;
        out[3] = self.fec_block_idx;
        out[4..8].copy_from_slice(&self.frame_id.to_be_bytes());
        out[8..16].copy_from_slice(&self.timestamp_us.to_be_bytes());
        out[16] = self.fec_block_count;
        out[17] = self.shard_idx;
        out[18] = self.data_shards;
        out[19] = self.parity_shards;
        out[20..22].copy_from_slice(&self.payload_len.to_be_bytes());
        out[22..24].copy_from_slice(&self.reserved.to_be_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < VIDEO_INNER_HEADER_LEN {
            return Err(ProtocolError::Truncated {
                expected: VIDEO_INNER_HEADER_LEN,
                actual: bytes.len(),
            });
        }
        let channel_id = ChannelId::from_u8(bytes[0])?;
        Ok(Self {
            channel_id,
            media_flags: bytes[1],
            stream_id: bytes[2],
            fec_block_idx: bytes[3],
            frame_id: u32::from_be_bytes(bytes[4..8].try_into().unwrap()),
            timestamp_us: u64::from_be_bytes(bytes[8..16].try_into().unwrap()),
            fec_block_count: bytes[16],
            shard_idx: bytes[17],
            data_shards: bytes[18],
            parity_shards: bytes[19],
            payload_len: u16::from_be_bytes([bytes[20], bytes[21]]),
            reserved: u16::from_be_bytes([bytes[22], bytes[23]]),
        })
    }
}

/// 8-byte lightweight encrypted inner header for Opus audio (`AudioDown` / `VoiceUp`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioInnerHeader {
    pub channel_id: ChannelId,
    pub flags: u8,
    pub seq: u16,
    /// 48kHz RTP-style sample timestamp (wraps every ~24.8 hours).
    pub timestamp_48k: u32,
}

impl AudioInnerHeader {
    pub fn encode(&self) -> [u8; AUDIO_INNER_HEADER_LEN] {
        let mut out = [0u8; AUDIO_INNER_HEADER_LEN];
        out[0] = self.channel_id as u8;
        out[1] = self.flags;
        out[2..4].copy_from_slice(&self.seq.to_be_bytes());
        out[4..8].copy_from_slice(&self.timestamp_48k.to_be_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < AUDIO_INNER_HEADER_LEN {
            return Err(ProtocolError::Truncated {
                expected: AUDIO_INNER_HEADER_LEN,
                actual: bytes.len(),
            });
        }
        Ok(Self {
            channel_id: ChannelId::from_u8(bytes[0])?,
            flags: bytes[1],
            seq: u16::from_be_bytes([bytes[2], bytes[3]]),
            timestamp_48k: u32::from_be_bytes(bytes[4..8].try_into().unwrap()),
        })
    }
}

/// 8-byte lightweight encrypted inner header for high-frequency FPS input (`HighFreqInput`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HighFreqInputInnerHeader {
    pub channel_id: ChannelId,
    pub record_count: u8,
    pub input_seq: u16,
    pub client_ts_us: u32,
}

impl HighFreqInputInnerHeader {
    pub fn encode(&self) -> [u8; HIGH_FREQ_INPUT_INNER_HEADER_LEN] {
        let mut out = [0u8; HIGH_FREQ_INPUT_INNER_HEADER_LEN];
        out[0] = self.channel_id as u8;
        out[1] = self.record_count;
        out[2..4].copy_from_slice(&self.input_seq.to_be_bytes());
        out[4..8].copy_from_slice(&self.client_ts_us.to_be_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < HIGH_FREQ_INPUT_INNER_HEADER_LEN {
            return Err(ProtocolError::Truncated {
                expected: HIGH_FREQ_INPUT_INNER_HEADER_LEN,
                actual: bytes.len(),
            });
        }
        Ok(Self {
            channel_id: ChannelId::from_u8(bytes[0])?,
            record_count: bytes[1],
            input_seq: u16::from_be_bytes([bytes[2], bytes[3]]),
            client_ts_us: u32::from_be_bytes(bytes[4..8].try_into().unwrap()),
        })
    }
}

/// 8-byte lightweight encrypted inner header for micro-reliable discrete input (`DiscreteInput`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiscreteInputInnerHeader {
    pub channel_id: ChannelId,
    pub event_count: u8,
    pub peer_ack_seq: u16,
    pub peer_ack_bitmap: u32,
}

impl DiscreteInputInnerHeader {
    pub fn encode(&self) -> [u8; DISCRETE_INPUT_INNER_HEADER_LEN] {
        let mut out = [0u8; DISCRETE_INPUT_INNER_HEADER_LEN];
        out[0] = self.channel_id as u8;
        out[1] = self.event_count;
        out[2..4].copy_from_slice(&self.peer_ack_seq.to_be_bytes());
        out[4..8].copy_from_slice(&self.peer_ack_bitmap.to_be_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < DISCRETE_INPUT_INNER_HEADER_LEN {
            return Err(ProtocolError::Truncated {
                expected: DISCRETE_INPUT_INNER_HEADER_LEN,
                actual: bytes.len(),
            });
        }
        Ok(Self {
            channel_id: ChannelId::from_u8(bytes[0])?,
            event_count: bytes[1],
            peer_ack_seq: u16::from_be_bytes([bytes[2], bytes[3]]),
            peer_ack_bitmap: u32::from_be_bytes(bytes[4..8].try_into().unwrap()),
        })
    }
}

/// 4-byte lightweight encrypted inner header for gamepad haptics (`HapticsDown`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HapticsInnerHeader {
    pub channel_id: ChannelId,
    pub slot: u8,
    pub seq: u16,
}

impl HapticsInnerHeader {
    pub fn encode(&self) -> [u8; HAPTICS_INNER_HEADER_LEN] {
        let mut out = [0u8; HAPTICS_INNER_HEADER_LEN];
        out[0] = self.channel_id as u8;
        out[1] = self.slot;
        out[2..4].copy_from_slice(&self.seq.to_be_bytes());
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < HAPTICS_INNER_HEADER_LEN {
            return Err(ProtocolError::Truncated {
                expected: HAPTICS_INNER_HEADER_LEN,
                actual: bytes.len(),
            });
        }
        Ok(Self {
            channel_id: ChannelId::from_u8(bytes[0])?,
            slot: bytes[1],
            seq: u16::from_be_bytes([bytes[2], bytes[3]]),
        })
    }
}

/// Unencrypted Happy Eyeballs RTT & Path MTU probe packet (padded to requested target UDP payload size).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbePacket {
    pub pkt_type: UdpPacketType,
    pub probe_nonce: u64,
    pub sent_at_us: u64,
    pub target_payload_bytes: u16,
}

impl ProbePacket {
    pub const MIN_LEN: usize = OUTER_HEADER_LEN + 18;

    pub fn encode_padded(&self) -> Bytes {
        let total = usize::from(self.target_payload_bytes).max(Self::MIN_LEN);
        let mut buf = BytesMut::with_capacity(total);
        let outer = OuterHeader::new(self.pkt_type, 0, 0, self.probe_nonce);
        buf.extend_from_slice(&outer.encode());
        buf.put_u64(self.probe_nonce);
        buf.put_u64(self.sent_at_us);
        buf.put_u16(self.target_payload_bytes);
        if total > buf.len() {
            buf.resize(total, 0);
        }
        buf.freeze()
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() < Self::MIN_LEN {
            return Err(ProtocolError::Truncated {
                expected: Self::MIN_LEN,
                actual: bytes.len(),
            });
        }
        let outer = OuterHeader::decode(bytes)?;
        if !matches!(
            outer.pkt_type,
            UdpPacketType::ProbePing | UdpPacketType::ProbePong
        ) {
            return Err(ProtocolError::UnknownPacketType(outer.pkt_type as u8));
        }
        let probe_nonce = u64::from_be_bytes(bytes[20..28].try_into().unwrap());
        let sent_at_us = u64::from_be_bytes(bytes[28..36].try_into().unwrap());
        let target_payload_bytes = u16::from_be_bytes([bytes[36], bytes[37]]);
        Ok(Self {
            pkt_type: outer.pkt_type,
            probe_nonce,
            sent_at_us,
            target_payload_bytes,
        })
    }
}
