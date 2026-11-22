use std::net::SocketAddr;

use socket2::{Domain, Protocol, Socket, Type};
use tokio::net::UdpSocket;
use tracing::{debug, warn};

use crate::NetError;

/// Default target UDP socket buffer size (8 MiB, falling back cleanly to 4 MiB).
pub const RECOMMENDED_UDP_BUF_BYTES: usize = 8 * 1024 * 1024;
pub const MIN_UDP_BUF_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SocketBufReport {
    pub requested_bytes: usize,
    pub actual_recv_bytes: usize,
    pub actual_send_bytes: usize,
    pub below_minimum: bool,
}

/// Bind a non-blocking tokio `UdpSocket` with enlarged `SO_RCVBUF` and `SO_SNDBUF` (4–8 MB)
/// to absorb 4K120 IDR bursts without kernel drop.
pub fn bind_tuned_udp_socket(
    bind_addr: SocketAddr,
    target_buf_bytes: usize,
) -> Result<(UdpSocket, SocketBufReport), NetError> {
    let domain = match bind_addr {
        SocketAddr::V4(_) => Domain::IPV4,
        SocketAddr::V6(_) => Domain::IPV6,
    };
    let sock = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
    sock.set_reuse_address(true)?;
    sock.set_nonblocking(true)?;

    // Try requested size first, then fall back to 4 MiB if kernel rmem_max/wmem_max caps it.
    if sock.set_recv_buffer_size(target_buf_bytes).is_err() {
        let _ = sock.set_recv_buffer_size(MIN_UDP_BUF_BYTES);
    }
    if sock.set_send_buffer_size(target_buf_bytes).is_err() {
        let _ = sock.set_send_buffer_size(MIN_UDP_BUF_BYTES);
    }

    sock.bind(&bind_addr.into())?;

    let actual_recv_bytes = sock.recv_buffer_size().unwrap_or(0);
    let actual_send_bytes = sock.send_buffer_size().unwrap_or(0);
    let below_minimum =
        actual_recv_bytes < MIN_UDP_BUF_BYTES || actual_send_bytes < MIN_UDP_BUF_BYTES;

    if below_minimum {
        warn!(
            requested = target_buf_bytes,
            actual_recv = actual_recv_bytes,
            actual_send = actual_send_bytes,
            "UDP socket buffers below 4 MiB recommendation; consider raising net.core.rmem_max/wmem_max"
        );
    } else {
        debug!(
            actual_recv = actual_recv_bytes,
            actual_send = actual_send_bytes,
            "configured enlarged UDP socket buffers"
        );
    }

    let std_sock: std::net::UdpSocket = sock.into();
    let tokio_sock = UdpSocket::from_std(std_sock)?;
    Ok((
        tokio_sock,
        SocketBufReport {
            requested_bytes: target_buf_bytes,
            actual_recv_bytes,
            actual_send_bytes,
            below_minimum,
        },
    ))
}

/// Build a standard 102-byte Layer-2 Wake-on-LAN Magic Packet (`6x 0xFF` + `16x MAC`).
pub fn build_wol_magic_packet(mac: [u8; 6]) -> [u8; 102] {
    let mut pkt = [0u8; 102];
    pkt[0..6].fill(0xFF);
    for i in 0..16 {
        pkt[6 + i * 6..12 + i * 6].copy_from_slice(&mac);
    }
    pkt
}

/// Send a Layer-2 Wake-on-LAN UDP broadcast packet to wake a sleeping LAN Host.
pub async fn send_wol_magic_packet(
    mac: [u8; 6],
    broadcast_addr: SocketAddr,
) -> Result<(), NetError> {
    let sock = UdpSocket::bind("0.0.0.0:0").await?;
    sock.set_broadcast(true)?;
    let packet = build_wol_magic_packet(mac);
    sock.send_to(&packet, broadcast_addr).await?;
    Ok(())
}
