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
    // Fixed-port host listeners support live rebinding. Clients and WebRTC
    // peers request port zero and each need an independent receive queue.
    // On Linux, SO_REUSEADDR can allocate the same port to both peers.
    if bind_addr.port() != 0 {
        sock.set_reuse_address(true)?;
    }
    sock.set_nonblocking(true)?;

    // Stepped descending socket buffer negotiation: macOS XNU `sb_max_adj` (~7.11 MiB or ~3.55 MiB)
    // rejects 8 MiB with ENOBUFS; stepping 8M -> 6M -> 4M -> 2M -> 1M secures the largest kernel-allowed
    // buffer instead of silently falling all the way back to the ~192 KB OS default.
    set_buf_stepped(target_buf_bytes, |sz| sock.set_recv_buffer_size(sz));
    set_buf_stepped(target_buf_bytes, |sz| sock.set_send_buffer_size(sz));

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

fn set_buf_stepped<F: FnMut(usize) -> std::io::Result<()>>(requested: usize, mut setter: F) {
    let candidates = [
        requested,
        6 * 1024 * 1024,
        4 * 1024 * 1024,
        2 * 1024 * 1024,
        1024 * 1024,
    ];
    let mut prev = usize::MAX;
    for size in candidates {
        if size == 0 || size >= prev {
            continue;
        }
        if setter(size).is_ok() {
            return;
        }
        prev = size;
    }
}

/// Enable Don't-Fragment (DF) on a UDP socket so Path MTU probes accurately detect constrained MTUs
/// instead of being silently fragmented by intermediate IPv4 routers.
pub fn set_udp_dont_fragment(sock: &Socket, is_v4: bool) {
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        let fd = sock.as_raw_fd();
        if is_v4 {
            let val: libc::c_int = libc::IP_PMTUDISC_DO;
            unsafe {
                libc::setsockopt(
                    fd,
                    libc::IPPROTO_IP,
                    libc::IP_MTU_DISCOVER,
                    (&val as *const libc::c_int).cast(),
                    std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                );
            }
        } else {
            let val: libc::c_int = libc::IPV6_PMTUDISC_DO;
            unsafe {
                libc::setsockopt(
                    fd,
                    libc::IPPROTO_IPV6,
                    libc::IPV6_MTU_DISCOVER,
                    (&val as *const libc::c_int).cast(),
                    std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                );
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (sock, is_v4);
    }
}

/// Clone an independent `std::net::UdpSocket` handle referencing the same underlying bound
/// kernel socket (without mutating its non-blocking flag so Tokio's reactor stays unaffected).
pub fn clone_std_udp_socket(sock: &UdpSocket) -> std::io::Result<std::net::UdpSocket> {
    let cloned = socket2::SockRef::from(sock).try_clone()?;
    Ok(cloned.into())
}

/// Send up to 32 UDP datagrams to `peer` in a single kernel transition via `sendmmsg` on Linux,
/// falling back to standard `send_to` loops on other platforms.
pub fn send_udp_batch_std(
    sock: &std::net::UdpSocket,
    peer: SocketAddr,
    packets: &[&[u8]],
) -> std::io::Result<usize> {
    if packets.is_empty() {
        return Ok(0);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        const MAX_BATCH: usize = 32;
        let sock_addr: socket2::SockAddr = peer.into();
        let fd = sock.as_raw_fd();
        let mut total_sent = 0usize;

        for chunk in packets.chunks(MAX_BATCH) {
            let mut iovecs: [libc::iovec; MAX_BATCH] = unsafe { std::mem::zeroed() };
            let mut hdrs: [libc::mmsghdr; MAX_BATCH] = unsafe { std::mem::zeroed() };

            for (idx, pkt) in chunk.iter().enumerate() {
                iovecs[idx] = libc::iovec {
                    iov_base: pkt.as_ptr() as *mut libc::c_void,
                    iov_len: pkt.len(),
                };
                hdrs[idx].msg_hdr.msg_name = sock_addr.as_ptr() as *mut libc::c_void;
                hdrs[idx].msg_hdr.msg_namelen = sock_addr.len();
                hdrs[idx].msg_hdr.msg_iov = &mut iovecs[idx] as *mut libc::iovec;
                hdrs[idx].msg_hdr.msg_iovlen = 1;
            }

            let rc =
                unsafe { libc::sendmmsg(fd, hdrs.as_mut_ptr(), chunk.len() as libc::c_uint, 0) };
            if rc < 0 {
                let err = std::io::Error::last_os_error();
                if total_sent > 0 {
                    return Ok(total_sent);
                }
                return Err(err);
            }
            total_sent += rc as usize;
            if (rc as usize) < chunk.len() {
                break;
            }
        }
        Ok(total_sent)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let mut sent = 0usize;
        for pkt in packets {
            sock.send_to(pkt, peer)?;
            sent += 1;
        }
        Ok(sent)
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn ephemeral_udp_ports_are_exclusive() {
        // Verify the socket option directly so this is deterministic even when
        // the OS happens to pick distinct ephemeral ports.
        let mut sockets = Vec::new();
        for address in ["127.0.0.1:0", "0.0.0.0:0"] {
            let (udp, report) =
                bind_tuned_udp_socket(address.parse().unwrap(), RECOMMENDED_UDP_BUF_BYTES).unwrap();
            assert_eq!(report.requested_bytes, RECOMMENDED_UDP_BUF_BYTES);
            let port = udp.local_addr().unwrap().port();
            let socket = Socket::from(udp.into_std().unwrap());
            assert!(
                !socket.reuse_address().unwrap(),
                "ephemeral UDP must not opt into port sharing"
            );
            sockets.push((port, socket));
        }
        assert_ne!(sockets[0].0, sockets[1].0);
    }

    #[test]
    fn set_buf_stepped_selects_highest_kernel_allowed_size() {
        let mut tried = Vec::new();
        let mut chosen = 0usize;
        // Simulate macOS XNU `sb_max_adj` ~7.11 MiB (rejects 8 MiB, accepts 6 MiB)
        set_buf_stepped(8 * 1024 * 1024, |sz| {
            tried.push(sz);
            if sz <= 7 * 1024 * 1024 {
                chosen = sz;
                Ok(())
            } else {
                Err(std::io::Error::other("ENOBUFS"))
            }
        });
        assert_eq!(chosen, 6 * 1024 * 1024);
        assert_eq!(tried, vec![8 * 1024 * 1024, 6 * 1024 * 1024]);

        // Simulate stricter 3.5 MiB kernel ceiling (rejects 8M/6M/4M, accepts 2M)
        tried.clear();
        chosen = 0;
        set_buf_stepped(8 * 1024 * 1024, |sz| {
            tried.push(sz);
            if sz <= 3_500_000 {
                chosen = sz;
                Ok(())
            } else {
                Err(std::io::Error::other("ENOBUFS"))
            }
        });
        assert_eq!(chosen, 2 * 1024 * 1024);
    }
}
