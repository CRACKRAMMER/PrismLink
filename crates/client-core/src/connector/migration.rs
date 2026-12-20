//! Probe a direct UDP path alongside the live socket. Only the receive task
//! owns the candidate, so both sockets share the same packet sequence window.
use super::*;
use prismlink_protocol::UdpTxCipher;
use tokio::{net::UdpSocket, time::Instant as Deadline};

pub(super) struct Candidate {
    pub target: ClientUdpTarget,
    pub profile: Option<LinkProfile>,
    next_probe: Deadline,
    expires: Deadline,
    pub answered: bool,
}

impl Candidate {
    pub fn bind(dest: SocketAddr, profile: Option<LinkProfile>) -> Option<Self> {
        let bind = if dest.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        };
        let (sock, _) = bind_tuned_udp_socket(bind.parse().unwrap(), RECOMMENDED_UDP_BUF_BYTES)
            .map_err(|err| warn!(%err, "Unable to bind candidate UDP socket"))
            .ok()?;
        let now = Deadline::now();
        Some(Self {
            target: ClientUdpTarget {
                sock: Arc::new(sock),
                dest,
                relay_ticket: None,
            },
            profile,
            next_probe: now,
            expires: now + Duration::from_secs(2),
            answered: false,
        })
    }

    pub async fn respond(&mut self, wire: &[u8]) {
        if self
            .target
            .sock
            .send_to(wire, self.target.dest)
            .await
            .is_ok()
        {
            self.answered = true;
            // Ask for confirmation immediately even on a static desktop.
            self.next_probe = Deadline::now();
        }
    }

    pub fn confirmed(&self, kind: UdpPacketType, body: &[u8]) -> bool {
        self.answered
            && (kind == UdpPacketType::EncryptedData
                || (kind == UdpPacketType::EncryptedKeepalive
                    && body == [2, 0, 0, 0, 0, 0, 0, 0, 0]))
    }
}

/// The boolean identifies the socket which received the first datagram.
/// No extra timer, packet allocation or readiness polling on the steady path.
pub(super) async fn receive(
    active: &UdpSocket,
    candidate: &mut Option<Candidate>,
    cipher: &Mutex<UdpTxCipher>,
    buf: &mut [u8],
) -> Option<(usize, SocketAddr, bool)> {
    let Some(path) = candidate else {
        return active
            .recv_from(buf)
            .await
            .ok()
            .map(|(n, src)| (n, src, false));
    };
    loop {
        let now = Deadline::now();
        if now >= path.expires {
            warn!("UDP migration timed out, retaining current path");
            break;
        }
        if now >= path.next_probe {
            // Ordinary RTT nonces start at one. Reserve zero for probes,
            // without disturbing the live path's outstanding RTT measurement.
            let ping = cipher.lock().unwrap().seal_packet(
                UdpPacketType::EncryptedKeepalive,
                outer_flags::PATH_MIGRATION,
                &[1, 0, 0, 0, 0, 0, 0, 0, 0],
            );
            if let Ok((_, wire)) = ping {
                let _ = path.target.sock.send_to(&wire, path.target.dest).await;
            }
            path.next_probe = now + Duration::from_millis(250);
        }
        tokio::select! {
            _ = tokio::time::sleep_until(path.next_probe.min(path.expires)) => {}
            res = active.recv_from(buf) => return res.ok().map(|(n, src)| (n, src, false)),
            ready = path.target.sock.readable() => {
                if ready.is_err() { break; }
                match path.target.sock.try_recv_from(buf) {
                    Ok((n, src)) if src == path.target.dest => return Some((n, src, true)),
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                    Err(_) => break,
                }
            }
        }
    }
    // Re-evaluate the request watch immediately, even when the old path is silent.
    *candidate = None;
    None
}
