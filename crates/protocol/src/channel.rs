use bytes::{BufMut, Bytes, BytesMut};
use serde::{Deserialize, Serialize};

use crate::ProtocolError;

/// TLS 1.3 ALPN identifier for the PrismLink 2.0 persistent control plane & PluginBus stream.
pub const ALPN_CONTROL_V2: &[u8] = b"prismlink-ctrl/2";
/// TLS 1.3 ALPN identifier for PrismLink 2.0 on-demand parallel bulk data streams.
pub const ALPN_BULK_V2: &[u8] = b"prismlink-bulk/2";
/// Hard per-frame limit before authentication succeeds (anti-OOM DoS guard).
pub const CONTROL_FRAME_MAX_PRE_AUTH: usize = 64 * 1024;
/// Hard per-frame limit for post-auth ControlSignaling frames.
pub const CONTROL_FRAME_MAX_POST_AUTH: usize = 256 * 1024;
/// Hard per-frame limit for PluginBus envelopes (bulk payloads MUST use `prismlink-bulk/2`).
pub const PLUGIN_BUS_FRAME_MAX_BYTES: usize = 256 * 1024;

/// Unified channel multiplexer identifiers across TLS 1.3 TCP and encrypted UDP.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ChannelId {
    /// TLS 1.3 TCP, highest priority: pairing, capability negotiation, PLI/IDR, ABR telemetry.
    ControlSignaling = 0x01,
    /// Encrypted UDP, unreliable + chunked GF(2^8) RS-FEC: video downlink (never retransmit expired frames).
    VideoDown = 0x02,
    /// Encrypted UDP, unreliable + lightweight header: Opus 2.0/5.1/7.1 system audio downlink.
    AudioDown = 0x03,
    /// Encrypted UDP, unreliable + lightweight header: relative mouse, wheel, analog sticks, 6-axis gyro.
    HighFreqInput = 0x04,
    /// Encrypted UDP, unreliable + lightweight header: post-AEC3 Opus 10ms/20ms voice uplink.
    VoiceUp = 0x05,
    /// Encrypted UDP, micro-reliable (piggyback redundancy + SACK): keyboard/gamepad digital buttons.
    DiscreteInput = 0x06,
    /// TLS 1.3 TCP, legacy session clipboard channel.
    Clipboard = 0x07,
    /// TLS 1.3 TCP, medium priority: virtual display management.
    VirtualDisplay = 0x08,
    /// Encrypted UDP, micro-reliable: gamepad rumble motors & adaptive trigger haptics.
    HapticsDown = 0x09,
    /// Encrypted UDP, unreliable low-latency video uplink: client camera -> host virtual camera.
    CameraUplink = 0x0A,
    /// TLS 1.3 TCP, legacy session file transfer channel.
    FileTransfer = 0x0B,
    /// TLS 1.3 TCP, persistent cross-device collaboration PluginBus envelope (`prismlink.v2`).
    PluginBus = 0x0C,
}

impl ChannelId {
    pub fn from_u8(v: u8) -> Result<Self, ProtocolError> {
        match v {
            0x01 => Ok(Self::ControlSignaling),
            0x02 => Ok(Self::VideoDown),
            0x03 => Ok(Self::AudioDown),
            0x04 => Ok(Self::HighFreqInput),
            0x05 => Ok(Self::VoiceUp),
            0x06 => Ok(Self::DiscreteInput),
            0x07 => Ok(Self::Clipboard),
            0x08 => Ok(Self::VirtualDisplay),
            0x09 => Ok(Self::HapticsDown),
            0x0A => Ok(Self::CameraUplink),
            0x0B => Ok(Self::FileTransfer),
            0x0C => Ok(Self::PluginBus),
            other => Err(ProtocolError::UnknownChannelId(other)),
        }
    }

    pub const fn is_reliable_tcp(self) -> bool {
        matches!(
            self,
            Self::ControlSignaling
                | Self::Clipboard
                | Self::VirtualDisplay
                | Self::FileTransfer
                | Self::PluginBus
        )
    }

    /// Lower numeric value = higher scheduling priority on the TCP control plane mux.
    pub const fn tcp_priority(self) -> u8 {
        match self {
            Self::ControlSignaling => 0,
            Self::PluginBus | Self::VirtualDisplay => 1,
            Self::Clipboard => 2,
            Self::FileTransfer => 3,
            _ => 4,
        }
    }
}

/// Length-prefixed reliable frame transported over the TLS 1.3 TCP channel mux.
///
/// Wire layout: `[channel_id: 1B | flags: 1B | length: 4B BE | payload: length B]`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TcpMuxFrame {
    pub channel: ChannelId,
    pub flags: u8,
    pub payload: Bytes,
}

impl TcpMuxFrame {
    pub const HEADER_LEN: usize = 6;
    pub const MAX_PAYLOAD_LEN: usize = 4 * 1024 * 1024; // 4 MiB hard cap per frame

    pub fn new(channel: ChannelId, payload: Bytes) -> Self {
        Self {
            channel,
            flags: 0,
            payload,
        }
    }

    pub fn encode(&self) -> Result<Bytes, ProtocolError> {
        if self.payload.len() > Self::MAX_PAYLOAD_LEN {
            return Err(ProtocolError::InvalidPayload(format!(
                "tcp mux payload {} exceeds max {}",
                self.payload.len(),
                Self::MAX_PAYLOAD_LEN
            )));
        }
        let mut buf = BytesMut::with_capacity(Self::HEADER_LEN + self.payload.len());
        buf.put_u8(self.channel as u8);
        buf.put_u8(self.flags);
        buf.put_u32(self.payload.len() as u32);
        buf.extend_from_slice(&self.payload);
        Ok(buf.freeze())
    }

    pub fn decode_header(
        header: &[u8; Self::HEADER_LEN],
    ) -> Result<(ChannelId, u8, usize), ProtocolError> {
        let channel = ChannelId::from_u8(header[0])?;
        let flags = header[1];
        let len = u32::from_be_bytes([header[2], header[3], header[4], header[5]]) as usize;
        if len > Self::MAX_PAYLOAD_LEN {
            return Err(ProtocolError::InvalidPayload(format!(
                "tcp mux frame length {len} exceeds max {}",
                Self::MAX_PAYLOAD_LEN
            )));
        }
        Ok((channel, flags, len))
    }
}
