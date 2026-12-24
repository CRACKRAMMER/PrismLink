use std::net::SocketAddr;
use std::sync::{Arc, Mutex, RwLock};

use async_trait::async_trait;
use bytes::{Buf, Bytes, BytesMut};
use prismlink_protocol::{
    ChannelId, LinkProfile, OuterHeader, ProtocolError, TcpMuxFrame, UdpCipherSession,
    UdpPacketType, UdpRxCipher, UdpTxCipher, outer_flags,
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
    read_tcp_mux_frame_limited(reader, TcpMuxFrame::MAX_PAYLOAD_LEN).await
}

/// Read a single length-prefixed `TcpMuxFrame` enforcing a caller-supplied maximum payload length
/// (e.g., 64 KiB before client authentication succeeds to prevent pre-auth OOM DoS).
pub async fn read_tcp_mux_frame_limited<R: AsyncRead + Unpin>(
    reader: &mut R,
    max_payload_len: usize,
) -> Result<TcpMuxFrame, NetError> {
    let mut hdr = [0u8; TcpMuxFrame::HEADER_LEN];
    reader.read_exact(&mut hdr).await?;
    let (channel, flags, len) = TcpMuxFrame::decode_header(&hdr)?;
    if len > max_payload_len {
        return Err(NetError::Protocol(ProtocolError::InvalidPayload(format!(
            "TCP mux frame payload {len} exceeds max allowed {max_payload_len}"
        ))));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    Ok(TcpMuxFrame {
        channel,
        flags,
        payload: Bytes::from(buf),
    })
}

/// Cancellation-safe streaming reader for length-prefixed `TcpMuxFrame`s.
///
/// Unlike `read_tcp_mux_frame` (which uses sequential `read_exact` calls into local buffers and
/// discards partially read bytes if cancelled inside `tokio::select!`), `TcpMuxReader` retains
/// unread bytes in an internal `BytesMut` across polls and only awaits cancellation-safe
/// `AsyncReadExt::read_buf`.
pub struct TcpMuxReader<R> {
    reader: R,
    buf: BytesMut,
    max_payload_len: usize,
}

impl<R: AsyncRead + Unpin> TcpMuxReader<R> {
    pub fn new(reader: R) -> Self {
        Self::with_limit(reader, TcpMuxFrame::MAX_PAYLOAD_LEN)
    }

    pub fn with_limit(reader: R, max_payload_len: usize) -> Self {
        Self {
            reader,
            buf: BytesMut::with_capacity(4096),
            max_payload_len,
        }
    }

    pub async fn next_frame(&mut self) -> Result<TcpMuxFrame, NetError> {
        loop {
            if self.buf.len() >= TcpMuxFrame::HEADER_LEN {
                let hdr: [u8; TcpMuxFrame::HEADER_LEN] =
                    self.buf[..TcpMuxFrame::HEADER_LEN].try_into().unwrap();
                let (channel, flags, len) = TcpMuxFrame::decode_header(&hdr)?;
                if len > self.max_payload_len {
                    return Err(NetError::Protocol(ProtocolError::InvalidPayload(format!(
                        "TCP mux frame payload {len} exceeds max allowed {}",
                        self.max_payload_len
                    ))));
                }
                let total = TcpMuxFrame::HEADER_LEN + len;
                if self.buf.len() >= total {
                    self.buf.advance(TcpMuxFrame::HEADER_LEN);
                    let payload = self.buf.split_to(len).freeze();
                    return Ok(TcpMuxFrame {
                        channel,
                        flags,
                        payload,
                    });
                }
                let needed = (total - self.buf.len()).min(64 * 1024);
                if self.buf.capacity() - self.buf.len() < needed {
                    self.buf.reserve(needed);
                }
            } else if self.buf.capacity() - self.buf.len() < 256 {
                self.buf.reserve(4096);
            }

            let n = self.reader.read_buf(&mut self.buf).await?;
            if n == 0 {
                return Err(NetError::Io(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "TCP mux stream closed",
                )));
            }
        }
    }
}

/// Native ultra-low-latency transport pairing:
/// - TLS 1.3 TCP stream (`ControlSignaling`, `Clipboard`, `VirtualDisplay`)
/// - Encrypted UDP data plane (`Aes128Gcm`, 20B AAD, 1024-bit replay window, split TX/RX ciphers)
pub struct NativeTransport<S> {
    tcp_writer: AsyncMutex<tokio::io::WriteHalf<S>>,
    udp_socket: Arc<UdpSocket>,
    peer_udp_addr: RwLock<SocketAddr>,
    pending_migration: Mutex<Option<(SocketAddr, [u8; 8], std::time::Instant)>>,
    last_challenge_sent: Mutex<Option<std::time::Instant>>,
    tx_cipher: Mutex<UdpTxCipher>,
    rx_cipher: Mutex<UdpRxCipher>,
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
        let (tx_cipher, rx_cipher) = cipher.split();
        let (read_half, write_half) = tokio::io::split(tls_stream);
        let transport = Self {
            tcp_writer: AsyncMutex::new(write_half),
            udp_socket,
            peer_udp_addr: RwLock::new(initial_peer_udp),
            pending_migration: Mutex::new(None),
            last_challenge_sent: Mutex::new(None),
            tx_cipher: Mutex::new(tx_cipher),
            rx_cipher: Mutex::new(rx_cipher),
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

    /// Receive, authenticate, and decrypt the next UDP datagram using a caller-supplied scratch buffer.
    pub async fn recv_udp_datagram_into(
        &self,
        recv_buf: &mut [u8],
        plaintext_out: &mut Vec<u8>,
    ) -> Result<(OuterHeader, Option<SocketAddr>), NetError> {
        let (n, from) = self.udp_socket.recv_from(recv_buf).await?;

        let outer = {
            let mut rx = self.rx_cipher.lock().unwrap();
            rx.open_packet_into(&recv_buf[..n], plaintext_out)?
        };

        // Validate UDP address migration via QUIC-style PathChallenge/PathResponse before
        // switching `peer_udp_addr` so spoofed source addresses cannot hijack egress (R2-M6).
        let mut migrated_from = None;
        if *self.peer_udp_addr.read().unwrap() != from {
            if outer.pkt_type == UdpPacketType::PathResponse && plaintext_out.len() == 8 {
                let verified = {
                    let mut pm = self.pending_migration.lock().unwrap();
                    if let Some((cand, tok, issued_at)) = *pm
                        && cand == from
                        && issued_at.elapsed() <= std::time::Duration::from_secs(2)
                        && plaintext_out.as_slice() == tok.as_slice()
                    {
                        *pm = None;
                        true
                    } else {
                        false
                    }
                };
                if verified {
                    let mut peer = self.peer_udp_addr.write().unwrap();
                    if *peer != from {
                        migrated_from = Some(*peer);
                        *peer = from;
                    }
                }
            } else {
                let should_challenge = {
                    let mut last = self.last_challenge_sent.lock().unwrap();
                    if last.is_none_or(|t| t.elapsed() >= std::time::Duration::from_millis(500)) {
                        *last = Some(std::time::Instant::now());
                        true
                    } else {
                        false
                    }
                };
                if should_challenge {
                    let mut token = [0u8; 8];
                    rand::RngCore::fill_bytes(&mut rand::rngs::OsRng, &mut token);
                    *self.pending_migration.lock().unwrap() =
                        Some((from, token, std::time::Instant::now()));
                    let wire_ch = {
                        let mut tx = self.tx_cipher.lock().unwrap();
                        tx.seal_packet(
                            UdpPacketType::PathChallenge,
                            outer_flags::PATH_MIGRATION,
                            &token,
                        )
                    };
                    if let Ok((_, pkt)) = wire_ch {
                        let _ = self.udp_socket.send_to(&pkt, from).await;
                    }
                }
            }
        }

        Ok((outer, migrated_from))
    }

    /// Receive, authenticate, and decrypt the next UDP datagram.
    pub async fn recv_udp_datagram(
        &self,
    ) -> Result<(OuterHeader, Bytes, Option<SocketAddr>), NetError> {
        let mut buf = [0u8; 2048];
        let mut plaintext = Vec::with_capacity(1500);
        let (outer, migrated_from) = self
            .recv_udp_datagram_into(&mut buf, &mut plaintext)
            .await?;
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
            let mut tx = self.tx_cipher.lock().unwrap();
            tx.seal_packet(pkt_type, flags, plaintext_inner)?
        };
        let peer = self.current_peer_udp_addr();
        self.udp_socket.send_to(&wire, peer).await?;
        Ok(seq)
    }

    fn update_link_profile(&self, profile: LinkProfile) {
        {
            let mut tx = self.tx_cipher.lock().unwrap();
            tx.update_link_profile(&profile);
        }
        *self.profile.write().unwrap() = profile;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::AsyncWriteExt;

    #[tokio::test]
    async fn tcp_mux_reader_is_cancellation_safe_under_select_interruption() {
        let (mut writer, reader_io) = tokio::io::duplex(64);
        let expected: Vec<Vec<u8>> = (0..32u8)
            .map(|i| {
                let len = ((i as usize) * 19 + 3) % 257;
                (0..len).map(|j| i.wrapping_add(j as u8)).collect()
            })
            .collect();
        let to_send = expected.clone();

        let writer_task = tokio::spawn(async move {
            for (idx, payload) in to_send.into_iter().enumerate() {
                let frame = TcpMuxFrame::new(ChannelId::ControlSignaling, Bytes::from(payload));
                let encoded = frame.encode().unwrap();
                let step = (idx % 5) + 1;
                for chunk in encoded.chunks(step) {
                    writer.write_all(chunk).await.unwrap();
                    tokio::task::yield_now().await;
                }
            }
            writer.shutdown().await.unwrap();
        });

        let mut mux_reader = TcpMuxReader::new(reader_io);
        let mut received = Vec::with_capacity(expected.len());
        let mut cancel_ticks = 0usize;
        while received.len() < expected.len() {
            tokio::select! {
                res = mux_reader.next_frame() => {
                    let frame = res.expect("cancellation-safe reader must never lose framing");
                    assert_eq!(frame.channel, ChannelId::ControlSignaling);
                    received.push(frame.payload.to_vec());
                }
                _ = tokio::task::yield_now() => {
                    cancel_ticks += 1;
                }
            }
        }
        writer_task.await.unwrap();
        assert!(cancel_ticks > 0, "expected select! cancellations to occur");
        assert_eq!(received, expected);
    }
}
