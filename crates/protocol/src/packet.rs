use bytes::{BufMut, Bytes, BytesMut};

use crate::{ChannelId, ProtocolError};

pub const PROTOCOL_VERSION: u8 = 2;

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
    /// Request public discovery identity trailer (`ProbeHostInfo`) on `ProbePong`.
    pub const PROBE_REQUEST_HOST_INFO: u16 = 1 << 5;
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

/// Minimum padded UDP payload size for a discovery `ProbePing` requesting `ProbeHostInfo`.
/// Strictly >= `PROBE_DISCOVERY_MAX_REPLY_LEN` so UDP amplification factor is mathematically <= 1.0x.
pub const PROBE_DISCOVERY_REQUEST_LEN: usize = 192;
/// Hard ceiling for any `ProbePong` carrying a `ProbeHostInfo` trailer.
pub const PROBE_DISCOVERY_MAX_REPLY_LEN: usize = 192;
const PROBE_INFO_MAGIC: [u8; 4] = *b"PLHI";
const PROBE_INFO_MAX_NAME_BYTES: usize = 64;

/// Optional public host identity trailer appended after byte 38 of `ProbePong` when the client
/// sends a discovery `ProbePing` with `outer_flags::PROBE_REQUEST_HOST_INFO`.
///
/// Older clients ignore bytes beyond offset 38; older hosts ignore unknown flags and reply with
/// standard 38-byte `ProbePong`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeHostInfo {
    pub host_id: crate::NodeId,
    pub tcp_port: u16,
    pub platform_os: String,
    pub display_name: String,
}

impl ProbeHostInfo {
    fn platform_tag(os: &str) -> u8 {
        let low = os.to_ascii_lowercase();
        if low.contains("linux") {
            1
        } else if low.contains("win") {
            2
        } else if low.contains("mac") || low.contains("darwin") {
            3
        } else if low.contains("android") {
            4
        } else {
            0
        }
    }

    fn platform_str(tag: u8) -> &'static str {
        match tag {
            1 => "linux",
            2 => "windows",
            3 => "macos",
            4 => "android",
            _ => "unknown",
        }
    }

    /// Encode a `ProbePong` carrying this public discovery identity trailer (strictly <= 192 bytes).
    pub fn encode_pong(&self, probe_nonce: u64, sent_at_us: u64) -> Bytes {
        let mut name_bytes = self.display_name.as_bytes();
        if name_bytes.len() > PROBE_INFO_MAX_NAME_BYTES {
            let mut end = PROBE_INFO_MAX_NAME_BYTES;
            while end > 0 && !self.display_name.is_char_boundary(end) {
                end -= 1;
            }
            name_bytes = &name_bytes[..end];
        }
        // 38 (ProbePacket) + 4 (magic) + 16 (NodeId) + 2 (tcp_port) + 1 (os) + 1 (name_len) + name
        let total_len =
            ProbePacket::MIN_LEN + 4 + crate::NodeId::LEN + 2 + 1 + 1 + name_bytes.len();
        debug_assert!(total_len <= PROBE_DISCOVERY_MAX_REPLY_LEN);
        let mut buf = BytesMut::with_capacity(total_len);
        let outer = OuterHeader::new(
            UdpPacketType::ProbePong,
            outer_flags::PROBE_REQUEST_HOST_INFO,
            0,
            probe_nonce,
        );
        buf.extend_from_slice(&outer.encode());
        buf.put_u64(probe_nonce);
        buf.put_u64(sent_at_us);
        buf.put_u16(ProbePacket::MIN_LEN as u16);
        buf.extend_from_slice(&PROBE_INFO_MAGIC);
        buf.extend_from_slice(self.host_id.as_bytes());
        buf.put_u16(self.tcp_port);
        buf.put_u8(Self::platform_tag(&self.platform_os));
        buf.put_u8(name_bytes.len() as u8);
        buf.extend_from_slice(name_bytes);
        buf.freeze()
    }

    /// Parse optional `ProbeHostInfo` trailer from a received `ProbePong` datagram.
    pub fn decode_from_pong(bytes: &[u8]) -> Option<Self> {
        let min_trailer = ProbePacket::MIN_LEN + 4 + crate::NodeId::LEN + 2 + 1 + 1;
        if bytes.len() < min_trailer {
            return None;
        }
        let outer = OuterHeader::decode(bytes).ok()?;
        if outer.pkt_type != UdpPacketType::ProbePong {
            return None;
        }
        let t = &bytes[ProbePacket::MIN_LEN..];
        if t[0..4] != PROBE_INFO_MAGIC {
            return None;
        }
        let id_end = 4 + crate::NodeId::LEN;
        let host_id = crate::NodeId::try_from_slice(&t[4..id_end]).ok()?;
        let tcp_port = u16::from_be_bytes([t[id_end], t[id_end + 1]]);
        let os_tag = t[id_end + 2];
        let name_len = usize::from(t[id_end + 3]).min(PROBE_INFO_MAX_NAME_BYTES);
        let name_start = id_end + 4;
        if t.len() < name_start + name_len {
            return None;
        }
        let display_name =
            String::from_utf8_lossy(&t[name_start..name_start + name_len]).into_owned();
        Some(Self {
            host_id,
            tcp_port,
            platform_os: Self::platform_str(os_tag).to_owned(),
            display_name,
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

    /// Encode a padded discovery `ProbePing` requesting `ProbeHostInfo` (strictly >= 192B to prevent amplification).
    pub fn encode_discovery_ping(probe_nonce: u64, sent_at_us: u64) -> Bytes {
        Self::encode_discovery_ping_padded(
            probe_nonce,
            sent_at_us,
            PROBE_DISCOVERY_REQUEST_LEN as u16,
        )
    }

    /// Request identity on an MTU probe without reducing the test payload.
    pub fn encode_discovery_ping_padded(probe_nonce: u64, sent_at_us: u64, size: u16) -> Bytes {
        let size = size.max(PROBE_DISCOVERY_REQUEST_LEN as u16);
        let mut buf = BytesMut::with_capacity(usize::from(size));
        let outer = OuterHeader::new(
            UdpPacketType::ProbePing,
            outer_flags::PROBE_REQUEST_HOST_INFO,
            0,
            probe_nonce,
        );
        buf.extend_from_slice(&outer.encode());
        buf.put_u64(probe_nonce);
        buf.put_u64(sent_at_us);
        buf.put_u16(size);
        buf.resize(usize::from(size), 0);
        buf.freeze()
    }

    /// Returns `true` if a raw `ProbePing` datagram explicitly requested a `ProbeHostInfo` reply
    /// AND meets the anti-amplification minimum request length (>= 192 bytes).
    pub fn requests_host_info(bytes: &[u8]) -> bool {
        if bytes.len() < PROBE_DISCOVERY_REQUEST_LEN {
            return false;
        }
        OuterHeader::decode(bytes).is_ok_and(|outer| {
            outer.pkt_type == UdpPacketType::ProbePing
                && (outer.flags & outer_flags::PROBE_REQUEST_HOST_INFO) != 0
        })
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
