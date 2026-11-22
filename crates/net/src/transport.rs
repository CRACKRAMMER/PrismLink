use std::net::SocketAddr;
use std::sync::{Arc, Mutex, RwLock};

use async_trait::async_trait;
use bytes::Bytes;
use prismlink_protocol::{
    ChannelId, LinkProfile, OuterHeader, TcpMuxFrame, UdpCipherSession, UdpPacketType, outer_flags,
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::UdpSocket;
use tokio::sync::Mutex as AsyncMutex;

use crate::NetError;
use crate::prober::LinkWarning;

/// Events delivered by any `Transport` implementation (Native UDP+TCP or `str0m` WebRTC).
#[derive(Debug, Clone)]
pub enum TransportEvent {
    Reliable {
        channel: ChannelId,
        payload: Bytes,
    },
    Datagram {
        outer: OuterHeader,
        plaintext: Bytes,
        peer_addr: SocketAddr,
    },
    PathMigrated {
        old_addr: SocketAddr,
        new_addr: SocketAddr,
    },
    LinkProfileUpdated {
        profile: LinkProfile,
        warning: Option<LinkWarning>,
    },
    Disconnected,
}

/// Unified transport abstraction shared by Native (`NativeTransport`) and Web (`str0m` WebRTC).
#[async_trait]
pub trait Transport: Send + Sync {
    fn session_id(&self) -> u64;
    fn link_profile(&self) -> LinkProfile;
    async fn send_reliable(&self, channel: ChannelId, payload: Bytes) -> Result<(), NetError>;
    async fn send_datagram(
        &self,
        pkt_type: UdpPacketType,
        flags: u16,
        plaintext_inner: &[u8],
    ) -> Result<u64, NetError>;
    fn update_link_profile(&self, profile: LinkProfile);
}

/// Write a single length-prefixed `TcpMuxFrame` onto any async TLS 1.3 stream.
pub async fn write_tcp_mux_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    frame: &TcpMuxFrame,
) -> Result<(), NetError> {
    let encoded = frame.encode()?;
    writer.write_all(&encoded).await?;
    writer.flush().await?;
    Ok(())
}

/// Read a single length-prefixed `TcpMuxFrame` from any async TLS 1.3 stream.
pub async fn read_tcp_mux_frame<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<TcpMuxFrame, NetError> {
    let mut hdr = [0u8; TcpMuxFrame::HEADER_LEN];
    reader.read_exact(&mut hdr).await?;
    let (channel, flags, len) = TcpMuxFrame::decode_header(&hdr)?;
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(TcpMuxFrame {
        channel,
        flags,
        payload: Bytes::from(buf),
    })
}

/// Native ultra-low-latency transport pairing:
/// - TLS 1.3 TCP stream (`ControlSignaling`, `Clipboard`, `VirtualDisplay`)
/// - Encrypted UDP data plane (`Aes128Gcm`, 20B AAD, RFC 6479 64-bit replay window, `SessionID` migration)
pub struct NativeTransport<S> {
    tcp_writer: AsyncMutex<tokio::io::WriteHalf<S>>,
    udp_socket: Arc<UdpSocket>,
    peer_udp_addr: RwLock<SocketAddr>,
    cipher: Mutex<UdpCipherSession>,
    profile: RwLock<LinkProfile>,
    session_id: u64,
}

impl<S: AsyncRead + AsyncWrite + Send + Sync + 'static> NativeTransport<S> {
    pub fn split_new(
        tls_stream: S,
        udp_socket: Arc<UdpSocket>,
        initial_peer_udp: SocketAddr,
        cipher: UdpCipherSession,
        profile: LinkProfile,
    ) -> (Self, tokio::io::ReadHalf<S>) {
        let session_id = cipher.session_id();
        let (read_half, write_half) = tokio::io::split(tls_stream);
        let transport = Self {
            tcp_writer: AsyncMutex::new(write_half),
            udp_socket,
            peer_udp_addr: RwLock::new(initial_peer_udp),
            cipher: Mutex::new(cipher),
            profile: RwLock::new(profile),
            session_id,
        };
        (transport, read_half)
    }

    pub fn current_peer_udp_addr(&self) -> SocketAddr {
        *self.peer_udp_addr.read().unwrap()
    }

    pub fn udp_socket(&self) -> &Arc<UdpSocket> {
        &self.udp_socket
    }

    /// Receive, authenticate, and decrypt the next UDP datagram.
    /// Transparently migrates the active peer `SocketAddr` when a valid packet with matching
    /// `SessionID` arrives from a new source IP:Port (connection migration without session drop).
    pub async fn recv_udp_datagram(
        &self,
    ) -> Result<(OuterHeader, Bytes, Option<SocketAddr>), NetError> {
        let mut buf = vec![0u8; 2048];
        let (n, from) = self.udp_socket.recv_from(&mut buf).await?;

        let (outer, plaintext) = {
            let mut cipher = self.cipher.lock().unwrap();
            cipher.open_packet(&buf[..n])?
        };

        // Authenticated packet with our SessionID: update remote UDP endpoint if peer migrated!
        let mut migrated_from = None;
        {
            let mut peer = self.peer_udp_addr.write().unwrap();
            if *peer != from {
                migrated_from = Some(*peer);
                *peer = from;
            }
        }

        Ok((outer, Bytes::from(plaintext), migrated_from))
    }

    /// Explicitly send a `PATH_MIGRATION` keepalive ping from a new client socket/interface.
    pub async fn send_migration_ping(&self) -> Result<u64, NetError> {
        self.send_datagram(
            UdpPacketType::EncryptedKeepalive,
            outer_flags::PATH_MIGRATION,
            &[],
        )
        .await
    }
}

#[async_trait]
impl<S: AsyncRead + AsyncWrite + Send + Sync + 'static> Transport for NativeTransport<S> {
    fn session_id(&self) -> u64 {
        self.session_id
    }

    fn link_profile(&self) -> LinkProfile {
        self.profile.read().unwrap().clone()
    }

    async fn send_reliable(&self, channel: ChannelId, payload: Bytes) -> Result<(), NetError> {
        let frame = TcpMuxFrame::new(channel, payload);
        let mut writer = self.tcp_writer.lock().await;
        write_tcp_mux_frame(&mut *writer, &frame).await
    }

    async fn send_datagram(
        &self,
        pkt_type: UdpPacketType,
        flags: u16,
        plaintext_inner: &[u8],
    ) -> Result<u64, NetError> {
        let (seq, wire) = {
            let mut cipher = self.cipher.lock().unwrap();
            cipher.seal_packet(pkt_type, flags, plaintext_inner)?
        };
        let peer = self.current_peer_udp_addr();
        self.udp_socket.send_to(&wire, peer).await?;
        Ok(seq)
    }

    fn update_link_profile(&self, profile: LinkProfile) {
        {
            let mut cipher = self.cipher.lock().unwrap();
            cipher.update_link_profile(&profile);
        }
        *self.profile.write().unwrap() = profile;
    }
}
