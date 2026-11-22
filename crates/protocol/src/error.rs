use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("unsupported protocol version: {0}")]
    UnsupportedVersion(u8),

    #[error(
        "incompatible protocol version range: client [{client_min}..={client_max}], host [{host_min}..={host_max}]"
    )]
    IncompatibleVersionRange {
        client_min: u32,
        client_max: u32,
        host_min: u32,
        host_max: u32,
    },

    #[error("unknown packet type: 0x{0:02x}")]
    UnknownPacketType(u8),

    #[error("unknown channel id: 0x{0:02x}")]
    UnknownChannelId(u8),

    #[error("packet truncated: expected at least {expected} bytes, got {actual}")]
    Truncated { expected: usize, actual: usize },

    #[error("udp payload {actual} bytes exceeds link profile ceiling {max} bytes")]
    MtuCeilingExceeded { actual: usize, max: usize },

    #[error("session id mismatch: expected 0x{expected:016x}, got 0x{actual:016x}")]
    SessionIdMismatch { expected: u64, actual: u64 },

    #[error("replay attack or duplicate packet detected for seq {seq}")]
    ReplayDetected { seq: u64 },

    #[error("packet seq {seq} is too old for 64-bit sliding replay window (highest={highest})")]
    PacketTooOld { seq: u64, highest: u64 },

    #[error("aead authentication or decryption failed")]
    CryptoFailed,

    #[error("invalid exported keying material length: expected {expected}, got {actual}")]
    InvalidEkmLength { expected: usize, actual: usize },

    #[error("invalid identity key or node id: {0}")]
    InvalidIdentity(String),

    #[error("fec encoding/decoding error: {0}")]
    FecError(String),

    #[error("invalid frame payload: {0}")]
    InvalidPayload(String),

    #[error("no common video codec supported between client and host")]
    NoCommonVideoCodec,

    #[error("protobuf decode error: {0}")]
    ProtoDecode(#[from] prost::DecodeError),
}
