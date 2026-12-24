use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use prismlink_protocol::{LinkProfile, NodeId, ProbeHostInfo, ProbePacket, UdpPacketType};
use tokio::net::UdpSocket;
use tokio::task::JoinSet;

use crate::NetError;
use crate::discovery::{CandidateEndpoint, EndpointSource};

/// Explicit client-facing link warning emitted when a suboptimal path (such as DERP relay) is active.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkWarning {
    DerpRelayActive { region: Option<String> },
    RelayTunnelActive,
    ReducedPathMtu { probed_payload: u16 },
}

/// Measured Happy Eyeballs probe result for a single candidate endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathProbeResult {
    pub endpoint: CandidateEndpoint,
    pub rtt_min: Duration,
    pub rtt_avg: Duration,
    /// Largest UDP payload size confirmed reachable (`1420`, `1180`, or `1150`).
    pub path_mtu_payload: u16,
    pub resolved_profile: LinkProfile,
    pub warning: Option<LinkWarning>,
}

/// Final winning path chosen by Happy Eyeballs selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedPath {
    pub winner: PathProbeResult,
    pub alternatives: Vec<PathProbeResult>,
}

/// Determine the appropriate `LinkProfile` & optional `LinkWarning` for a candidate endpoint
/// given its source, Tailscale DERP metadata, and probed Path MTU payload.
pub fn resolve_link_profile(
    endpoint: &CandidateEndpoint,
    probed_mtu_payload: u16,
) -> (LinkProfile, Option<LinkWarning>) {
    match endpoint.source {
        EndpointSource::Tailscale => {
            if let Some(region) = &endpoint.tailscale_derp_region {
                (
                    LinkProfile::tailscale_derp(Some(region.clone())),
                    Some(LinkWarning::DerpRelayActive {
                        region: Some(region.clone()),
                    }),
                )
            } else {
                // Hard lock: Tailscale P2P NEVER exceeds 1180B payload (strict MTU 1280 WireGuard rule).
                (LinkProfile::tailscale_p2p(), None)
            }
        }
        EndpointSource::ZeroTier => {
            // ZeroTier overlay virtual Ethernet encapsulates traffic over WAN UDP: cap at the
            // safe P2P 1180B payload ceiling to prevent outer-UDP fragmentation while keeping
            // full 20-60 Mbps P2P throughput (physical LAN still wins tier 0 when both exist).
            (LinkProfile::tailscale_p2p(), None)
        }
        EndpointSource::LanMdns => {
            if probed_mtu_payload >= LinkProfile::LAN_MAX_UDP_PAYLOAD as u16 {
                (LinkProfile::lan_direct(), None)
            } else {
                (
                    LinkProfile::tailscale_p2p(),
                    Some(LinkWarning::ReducedPathMtu {
                        probed_payload: probed_mtu_payload,
                    }),
                )
            }
        }
        EndpointSource::RelayP2p => (LinkProfile::relay_p2p(), None),
        EndpointSource::RelayTunnel => (
            LinkProfile::relay_tunnel(endpoint.tailscale_derp_region.clone()),
            Some(LinkWarning::RelayTunnelActive),
        ),
        EndpointSource::StaticManual => {
            if is_tailscale_cgnat_ip(endpoint.udp_addr.ip()) {
                if let Some(region) = &endpoint.tailscale_derp_region {
                    (
                        LinkProfile::tailscale_derp(Some(region.clone())),
                        Some(LinkWarning::DerpRelayActive {
                            region: Some(region.clone()),
                        }),
                    )
                } else {
                    (LinkProfile::tailscale_p2p(), None)
                }
            } else if probed_mtu_payload >= LinkProfile::LAN_MAX_UDP_PAYLOAD as u16 {
                let mut profile = LinkProfile::lan_direct();
                profile.wol_capable = is_rfc1918_lan_ip(endpoint.udp_addr.ip());
                (profile, None)
            } else {
                (
                    LinkProfile::tailscale_p2p(),
                    Some(LinkWarning::ReducedPathMtu {
                        probed_payload: probed_mtu_payload,
                    }),
                )
            }
        }
    }
}

/// Deterministic Happy Eyeballs selection rule:
/// 0. If the user explicitly pinned a `preferred_ip` and it is reachable, it ALWAYS wins.
/// 1. Reachable physical **LAN Direct** (`LinkProfile::LanDirect`, bypasses TUN) ALWAYS wins over Tailscale.
/// 2. Next, reachable **Tailscale P2P** / **ZeroTier** (`1180B` ceiling).
/// 3. Finally, **Tailscale DERP** / **Relay Tunnel** (`1150B` ceiling + explicit warning).
///
/// Within the same tier, lowest average RTT wins.
pub fn select_best_path(results: Vec<PathProbeResult>) -> Option<SelectedPath> {
    select_best_path_with_preference(results, None)
}

pub fn select_best_path_with_preference(
    mut results: Vec<PathProbeResult>,
    preferred_ip: Option<IpAddr>,
) -> Option<SelectedPath> {
    if results.is_empty() {
        return None;
    }

    results.sort_by_key(|r| {
        let pinned_rank: u8 = if preferred_ip == Some(r.endpoint.tcp_addr.ip()) {
            0
        } else {
            1
        };
        let tier: u8 = match r.resolved_profile.kind {
            prismlink_protocol::LinkProfileKind::LanDirect => 0,
            prismlink_protocol::LinkProfileKind::TailscaleP2p => 1,
            prismlink_protocol::LinkProfileKind::RelayP2p => 2,
            prismlink_protocol::LinkProfileKind::TailscaleDerp
            | prismlink_protocol::LinkProfileKind::RelayTunnel => 3,
        };
        (pinned_rank, tier, r.rtt_avg, r.rtt_min)
    });

    let winner = results.remove(0);
    Some(SelectedPath {
        winner,
        alternatives: results,
    })
}

/// Concurrent Happy Eyeballs prober executing RTT + stepped Path MTU probes across all candidate endpoints.
pub struct PathProber {
    probe_timeout: Duration,
    expected_host_id: Option<NodeId>,
}

impl Default for PathProber {
    fn default() -> Self {
        Self::new(Duration::from_millis(450))
    }
}

impl PathProber {
    pub fn new(probe_timeout: Duration) -> Self {
        Self {
            probe_timeout,
            expected_host_id: None,
        }
    }

    /// Reject RTT and MTU samples from a different host at a reused address.
    /// TCP still performs the authoritative TLS identity check.
    pub fn with_expected_host_id(mut self, expected: Option<NodeId>) -> Self {
        self.expected_host_id = expected;
        self
    }

    pub async fn probe_and_select(
        &self,
        candidates: &[CandidateEndpoint],
    ) -> Result<SelectedPath, NetError> {
        self.probe_and_select_with_preference(candidates, None)
            .await
    }

    pub async fn probe_and_select_with_preference(
        &self,
        candidates: &[CandidateEndpoint],
        preferred_ip: Option<IpAddr>,
    ) -> Result<SelectedPath, NetError> {
        let mut tasks = JoinSet::new();
        for (idx, ep) in candidates.iter().cloned().enumerate() {
            let timeout = self.probe_timeout;
            let expected = self.expected_host_id;
            tasks.spawn(async move {
                probe_single_endpoint(ep, idx as u64 + 1, timeout, expected).await
            });
        }

        let mut reachable = Vec::new();
        while let Some(joined) = tasks.join_next().await {
            if let Ok(Ok(result)) = joined {
                reachable.push(result);
            }
        }

        select_best_path_with_preference(reachable, preferred_ip)
            .ok_or(NetError::NoReachableEndpoint)
    }
}

async fn probe_single_endpoint(
    endpoint: CandidateEndpoint,
    nonce_base: u64,
    timeout: Duration,
    expected: Option<NodeId>,
) -> Result<PathProbeResult, NetError> {
    if crate::discovery::is_unscoped_ipv6_link_local(endpoint.udp_addr)
        || crate::discovery::is_unscoped_ipv6_link_local(endpoint.tcp_addr)
    {
        return Err(NetError::NoReachableEndpoint);
    }
    let (domain, bind_addr, is_v4): (socket2::Domain, SocketAddr, bool) = match endpoint.udp_addr {
        SocketAddr::V4(_) => (socket2::Domain::IPV4, "0.0.0.0:0".parse().unwrap(), true),
        SocketAddr::V6(_) => (socket2::Domain::IPV6, "[::]:0".parse().unwrap(), false),
    };
    let raw_sock =
        socket2::Socket::new(domain, socket2::Type::DGRAM, Some(socket2::Protocol::UDP))?;
    raw_sock.set_nonblocking(true)?;
    crate::socket::set_udp_dont_fragment(&raw_sock, is_v4);
    raw_sock.bind(&bind_addr.into())?;
    let std_sock: std::net::UdpSocket = raw_sock.into();
    let sock = UdpSocket::from_std(std_sock)?;
    sock.connect(endpoint.udp_addr).await?;

    // Stepped Path MTU probe targets matching the 3 locked LinkProfile ceilings.
    let probe_sizes: &[u16] = match endpoint.source {
        EndpointSource::Tailscale | EndpointSource::ZeroTier => &[
            LinkProfile::TAILSCALE_P2P_MAX_UDP_PAYLOAD as u16,
            LinkProfile::TAILSCALE_DERP_MAX_UDP_PAYLOAD as u16,
        ],
        _ => &[
            LinkProfile::LAN_MAX_UDP_PAYLOAD as u16,
            LinkProfile::TAILSCALE_P2P_MAX_UDP_PAYLOAD as u16,
            LinkProfile::TAILSCALE_DERP_MAX_UDP_PAYLOAD as u16,
        ],
    };

    let mut rtts = Vec::new();
    let mut max_confirmed_mtu = 0u16;
    let mut recv_buf = vec![0u8; 2048];

    let ping = |nonce, size| {
        if expected.is_some() {
            ProbePacket::encode_discovery_ping_padded(nonce, 0, size)
        } else {
            ProbePacket {
                pkt_type: UdpPacketType::ProbePing,
                probe_nonce: nonce,
                sent_at_us: 0,
                target_payload_bytes: size,
            }
            .encode_padded()
        }
    };
    let valid_pong = |wire: &[u8], nonce| {
        ProbePacket::decode(wire).is_ok_and(|pong| {
            pong.pkt_type == UdpPacketType::ProbePong && pong.probe_nonce == nonce
        }) && expected.is_none_or(|id| {
            ProbeHostInfo::decode_from_pong(wire).is_some_and(|info| info.host_id == id)
        })
    };
    for (i, &size) in probe_sizes.iter().enumerate() {
        let nonce = (nonce_base << 16) | (i as u64 + 1);
        let wire = ping(nonce, size);
        let start = Instant::now();
        if sock.send(&wire).await.is_err() {
            continue;
        }

        let deadline = tokio::time::Instant::now() + timeout;
        let mut matched = false;
        while let Ok(Ok(n)) = tokio::time::timeout_at(deadline, sock.recv(&mut recv_buf)).await {
            if valid_pong(&recv_buf[..n], nonce) {
                matched = true;
                break;
            }
        }
        if matched {
            rtts.push(start.elapsed());
            max_confirmed_mtu = max_confirmed_mtu.max(size);
            // Once highest target size succeeds on the first try, take two quick warm follow-up
            // samples so cold ARP/socket wakeup jitter doesn't distort RTT.
            if i == 0 {
                for extra in 1..=2u64 {
                    let nonce_extra = nonce + extra * 1000;
                    let ping_extra = ping(nonce_extra, ProbePacket::MIN_LEN as u16);
                    let t_extra = Instant::now();
                    if sock.send(&ping_extra).await.is_ok() {
                        let extra_deadline = tokio::time::Instant::now() + timeout;
                        while let Ok(Ok(n_extra)) =
                            tokio::time::timeout_at(extra_deadline, sock.recv(&mut recv_buf)).await
                        {
                            if valid_pong(&recv_buf[..n_extra], nonce_extra) {
                                rtts.push(t_extra.elapsed());
                                break;
                            }
                        }
                    }
                }
                break;
            }
        }
    }

    if rtts.is_empty() {
        return Err(NetError::NoReachableEndpoint);
    }

    let rtt_min = *rtts.iter().min().unwrap();
    let mut rtt_ms_samples: Vec<f32> = rtts.iter().map(|d| d.as_secs_f32() * 1000.0).collect();
    let rtt_avg = Duration::from_secs_f32(
        summarize_rtt_samples_ms(&mut rtt_ms_samples).unwrap_or(0.0) / 1000.0,
    );

    let (resolved_profile, warning) = resolve_link_profile(&endpoint, max_confirmed_mtu);
    Ok(PathProbeResult {
        endpoint,
        rtt_min,
        rtt_avg,
        path_mtu_payload: max_confirmed_mtu,
        resolved_profile,
        warning,
    })
}

/// Host-side UDP probe echo responder: replies to `ProbePing` with a matching `ProbePong`.
pub async fn handle_probe_datagram(
    sock: &UdpSocket,
    datagram: &[u8],
    from: SocketAddr,
) -> Result<bool, NetError> {
    handle_probe_datagram_with_info(sock, datagram, from, None).await
}

/// Host-side UDP probe responder that optionally attaches public discovery metadata (`ProbeHostInfo`)
/// when the client sent an anti-amplification discovery ping (`>= 192B`, `PROBE_REQUEST_HOST_INFO`).
pub async fn handle_probe_datagram_with_info(
    sock: &UdpSocket,
    datagram: &[u8],
    from: SocketAddr,
    host_info: Option<&ProbeHostInfo>,
) -> Result<bool, NetError> {
    let Ok(ping) = ProbePacket::decode(datagram) else {
        return Ok(false);
    };
    if ping.pkt_type != UdpPacketType::ProbePing {
        return Ok(false);
    }
    if let Some(info) = host_info
        && ProbePacket::requests_host_info(datagram)
    {
        let reply = info.encode_pong(ping.probe_nonce, ping.sent_at_us);
        sock.send_to(&reply, from).await?;
        return Ok(true);
    }
    let pong = ProbePacket {
        pkt_type: UdpPacketType::ProbePong,
        probe_nonce: ping.probe_nonce,
        sent_at_us: ping.sent_at_us,
        target_payload_bytes: ProbePacket::MIN_LEN as u16,
    };
    sock.send_to(&pong.encode_padded(), from).await?;
    Ok(true)
}

/// Robustly summarize 1..N RTT samples (in milliseconds):
/// - 1 sample: returns that sample.
/// - 2 samples: returns the lower sample (rejects a single cold-start ARP/scheduler spike or jitter spike).
/// - 3+ samples: returns the median (rejects both cold-start spikes and isolated tail spikes while
///   preserving true WAN/VPN latency accurately).
pub fn summarize_rtt_samples_ms(samples: &mut [f32]) -> Option<f32> {
    if samples.is_empty() {
        return None;
    }
    samples.sort_by(f32::total_cmp);
    match samples.len() {
        1 => Some(samples[0]),
        2 => Some(samples[0]),
        n => Some(samples[n / 2]),
    }
}

/// Multi-sample UDP discovery probe returning `(Option<ProbeHostInfo>, robust_rtt_ms)`.
///
/// Retries up to 3 times within `timeout` (absorbing single-packet loss and cold Tailscale/ZeroTier
/// disco wakeups), then takes up to 2 lightweight warm RTT samples while budget remains.
/// Works seamlessly against both newer Hosts (returns `Some(ProbeHostInfo)` with the true Ed25519
/// `HostID` for multi-IP deduplication) and legacy v0.1.0/v0.1.1 Hosts (returns `None` + RTT).
pub async fn probe_udp_host_info(
    udp_addr: SocketAddr,
    timeout: Duration,
) -> Option<(Option<ProbeHostInfo>, f32)> {
    if crate::discovery::is_unscoped_ipv6_link_local(udp_addr) {
        return None;
    }
    let bind_addr: SocketAddr = match udp_addr {
        SocketAddr::V4(_) => "0.0.0.0:0".parse().unwrap(),
        SocketAddr::V6(_) => "[::]:0".parse().unwrap(),
    };
    let sock = UdpSocket::bind(bind_addr).await.ok()?;
    sock.connect(udp_addr).await.ok()?;
    let overall_deadline = Instant::now() + timeout;

    let base_nonce = rand::random::<u64>();
    let mut sent_pings: [(u64, Instant); 3] = [(0, Instant::now()); 3];
    let mut sent_count = 0usize;
    let mut buf = [0u8; 512];
    let mut matched: Option<(Option<ProbeHostInfo>, f32)> = None;

    // Retry intervals scaled to timeout (up to 3 total attempts) so a single lost datagram or
    // cold ARP/WireGuard wakeup never causes a false-offline host card.
    let retry_slice = (timeout / 3).clamp(Duration::from_millis(120), Duration::from_millis(320));
    for attempt in 0..3usize {
        let rem = overall_deadline.saturating_duration_since(Instant::now());
        if rem < Duration::from_millis(10) {
            break;
        }
        let nonce = base_nonce.wrapping_add((attempt as u64).wrapping_mul(0x517C_C1B7_2722_0A95));
        let wire = ProbePacket::encode_discovery_ping(nonce, 0);
        let sent_at = Instant::now();
        if sock.send(&wire).await.is_ok() {
            sent_pings[sent_count] = (nonce, sent_at);
            sent_count += 1;
        }
        let wait_budget = if attempt < 2 {
            rem.min(retry_slice)
        } else {
            rem
        };
        let attempt_deadline = Instant::now() + wait_budget;
        loop {
            let step_rem = attempt_deadline.saturating_duration_since(Instant::now());
            if step_rem.is_zero() {
                break;
            }
            match tokio::time::timeout(step_rem, sock.recv(&mut buf)).await {
                Ok(Ok(n)) => {
                    if let Ok(pkt) = ProbePacket::decode(&buf[..n])
                        && pkt.pkt_type == UdpPacketType::ProbePong
                        && let Some((_, t0)) = sent_pings[..sent_count]
                            .iter()
                            .find(|(sn, _)| *sn == pkt.probe_nonce)
                    {
                        let info = ProbeHostInfo::decode_from_pong(&buf[..n]);
                        matched = Some((info, t0.elapsed().as_secs_f32() * 1000.0));
                        break;
                    }
                }
                Ok(Err(_)) => break,
                Err(_) => break,
            }
        }
        if matched.is_some() {
            break;
        }
    }

    let (info, first_rtt) = matched?;
    let mut samples = Vec::with_capacity(3);
    samples.push(first_rtt);

    // Take up to 2 warm follow-up samples while remaining timeout budget allows, rejecting
    // single cold-start ARP/scheduler spikes without delaying offline detection.
    for extra in 1..=2u64 {
        let rem = overall_deadline.saturating_duration_since(Instant::now());
        if rem < Duration::from_millis(15) {
            break;
        }
        let sample_budget = rem.min(Duration::from_millis(120));
        let warm_nonce = base_nonce.wrapping_add(extra * 0x9E37_79B9);
        let warm_ping = ProbePacket::encode_discovery_ping(warm_nonce, 0);
        let t_warm = Instant::now();
        if sock.send(&warm_ping).await.is_err() {
            break;
        }
        if let Ok(Ok(wn)) = tokio::time::timeout(sample_budget, sock.recv(&mut buf)).await
            && let Ok(wpkt) = ProbePacket::decode(&buf[..wn])
            && wpkt.pkt_type == UdpPacketType::ProbePong
            && wpkt.probe_nonce == warm_nonce
            && info.as_ref().is_none_or(|first| {
                ProbeHostInfo::decode_from_pong(&buf[..wn])
                    .is_some_and(|next| next.host_id == first.host_id)
            })
        {
            samples.push(t_warm.elapsed().as_secs_f32() * 1000.0);
        }
    }

    let rtt_ms = summarize_rtt_samples_ms(&mut samples)?;
    Some((info, rtt_ms))
}

/// Authenticated TLS 1.3 TCP liveness fallback probe for hosts whose UDP probe port is blocked.
///
/// Unlike a bare TCP connect (which Clash/Mihomo/Surge TUN proxies falsely ACK on powered-off
/// machines), this verifies the Host's Ed25519 certificate matches `expected_host_id` via TLS 1.3
/// ServerHello + CertificateVerify before immediately closing the socket without consuming auth
/// rate limits. Returns measured handshake RTT in milliseconds when verified.
pub async fn probe_tcp_tls_host_id(
    tcp_addr: SocketAddr,
    expected_host_id: prismlink_protocol::NodeId,
    timeout: Duration,
) -> Option<f32> {
    if crate::discovery::is_unscoped_ipv6_link_local(tcp_addr) {
        return None;
    }
    let deadline = tokio::time::Instant::now() + timeout;
    let start = Instant::now();
    let stream = tokio::time::timeout_at(deadline, tokio::net::TcpStream::connect(tcp_addr))
        .await
        .ok()?
        .ok()?;
    let _ = stream.set_nodelay(true);
    let ephemeral = prismlink_protocol::IdentityKeypair::generate();
    let tls_cfg = crate::tls::build_tls13_client_config(
        &ephemeral,
        crate::tls::PeerTrustPolicy::Pinned(expected_host_id),
    )
    .ok()?;
    let connector = tokio_rustls::TlsConnector::from(tls_cfg);
    let sni = rustls_pki_types::ServerName::try_from("prismlink.local").ok()?;
    let tls_stream = tokio::time::timeout_at(deadline, connector.connect(sni, stream))
        .await
        .ok()?
        .ok()?;
    let rtt_ms = start.elapsed().as_secs_f32() * 1000.0;
    drop(tls_stream);
    Some(rtt_ms)
}

pub fn is_tailscale_cgnat_ip(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            a == 100 && (64..=127).contains(&b)
        }
        IpAddr::V6(v6) => {
            let segs = v6.segments();
            segs[0] == 0xfd7a && segs[1] == 0x115c && segs[2] == 0xa1e0
        }
    }
}

pub fn is_rfc1918_lan_ip(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.is_private() || v4.is_loopback() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback() || ((v6.segments()[0] & 0xfe00) == 0xfc00),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn select_best_path_honors_pinned_preferred_ip_over_lan_tier() {
        let lan_ip = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 10));
        let zt_ip = IpAddr::V4(Ipv4Addr::new(10, 147, 20, 5));
        let lan_ep = CandidateEndpoint {
            source: EndpointSource::LanMdns,
            tcp_addr: SocketAddr::new(lan_ip, 48989),
            udp_addr: SocketAddr::new(lan_ip, 48990),
            tailscale_derp_region: None,
        };
        let zt_ep = CandidateEndpoint {
            source: EndpointSource::ZeroTier,
            tcp_addr: SocketAddr::new(zt_ip, 48989),
            udp_addr: SocketAddr::new(zt_ip, 48990),
            tailscale_derp_region: None,
        };
        let results = vec![
            PathProbeResult {
                endpoint: lan_ep.clone(),
                rtt_min: Duration::from_millis(1),
                rtt_avg: Duration::from_millis(1),
                path_mtu_payload: 1420,
                resolved_profile: LinkProfile::lan_direct(),
                warning: None,
            },
            PathProbeResult {
                endpoint: zt_ep.clone(),
                rtt_min: Duration::from_millis(12),
                rtt_avg: Duration::from_millis(14),
                path_mtu_payload: 1180,
                resolved_profile: LinkProfile::tailscale_p2p(),
                warning: None,
            },
        ];

        // Without pinning, physical LAN Direct (tier 0) wins over ZeroTier (tier 1).
        let unpinned = select_best_path_with_preference(results.clone(), None).unwrap();
        assert_eq!(unpinned.winner.endpoint.tcp_addr.ip(), lan_ip);

        // With ZeroTier IP explicitly pinned, ZeroTier wins while keeping its locked 1180B MTU.
        let pinned = select_best_path_with_preference(results.clone(), Some(zt_ip)).unwrap();
        assert_eq!(pinned.winner.endpoint.tcp_addr.ip(), zt_ip);
        assert_eq!(
            pinned.winner.resolved_profile.max_udp_payload_bytes,
            LinkProfile::TAILSCALE_P2P_MAX_UDP_PAYLOAD
        );

        // If pinned IP is unreachable (absent from probe results), fall back cleanly to LAN.
        let offline_pin = IpAddr::V4(Ipv4Addr::new(100, 64, 0, 99));
        let fallback = select_best_path_with_preference(results, Some(offline_pin)).unwrap();
        assert_eq!(fallback.winner.endpoint.tcp_addr.ip(), lan_ip);
    }

    #[test]
    fn summarize_rtt_samples_rejects_cold_and_tail_outliers_while_preserving_wan() {
        assert_eq!(summarize_rtt_samples_ms(&mut []), None);
        assert_eq!(summarize_rtt_samples_ms(&mut [1.2]), Some(1.2));
        // Cold first sample rejected with 2 or 3 samples
        assert_eq!(summarize_rtt_samples_ms(&mut [9.5, 0.45]), Some(0.45));
        assert_eq!(summarize_rtt_samples_ms(&mut [9.5, 0.45, 0.55]), Some(0.55));
        // Tail jitter spike rejected
        assert_eq!(summarize_rtt_samples_ms(&mut [0.4, 0.5, 18.0]), Some(0.5));
        // True high-latency WAN/VPN preserved accurately
        assert_eq!(
            summarize_rtt_samples_ms(&mut [28.4, 27.9, 28.1]),
            Some(28.1)
        );
    }

    #[tokio::test]
    async fn pinned_path_requires_the_expected_udp_host_and_preserves_mtu() {
        let expected = NodeId::from_bytes([1; 16]);
        let other = NodeId::from_bytes([2; 16]);
        for reply in [Some(other), None, Some(expected)] {
            let sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            let addr = sock.local_addr().unwrap();
            let candidate = CandidateEndpoint {
                source: EndpointSource::LanMdns,
                tcp_addr: addr,
                udp_addr: addr,
                tailscale_derp_region: None,
            };
            let responder = tokio::spawn(async move {
                let info = reply.map(|host_id| ProbeHostInfo {
                    host_id,
                    tcp_port: addr.port(),
                    platform_os: "linux".into(),
                    display_name: "Lab".into(),
                });
                for index in 0..3 {
                    let mut buf = [0u8; 1500];
                    let (n, from) = sock.recv_from(&mut buf).await.unwrap();
                    assert!(ProbePacket::requests_host_info(&buf[..n]));
                    if index == 0 {
                        assert_eq!(n, 1420);
                    }
                    assert_eq!(
                        usize::from(ProbePacket::decode(&buf[..n]).unwrap().target_payload_bytes),
                        n
                    );
                    handle_probe_datagram_with_info(&sock, &buf[..n], from, info.as_ref())
                        .await
                        .unwrap();
                }
            });
            let result = PathProber::new(Duration::from_millis(300))
                .with_expected_host_id(Some(expected))
                .probe_and_select(&[candidate])
                .await;
            tokio::time::timeout(Duration::from_secs(2), responder)
                .await
                .unwrap()
                .unwrap();
            if reply == Some(expected) {
                assert_eq!(result.unwrap().winner.path_mtu_payload, 1420);
            } else {
                assert!(matches!(result, Err(NetError::NoReachableEndpoint)));
            }
        }
    }

    #[tokio::test]
    async fn probe_udp_host_info_takes_multi_sample_rtt_against_echo_responder() {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = server.local_addr().unwrap();
        let echo_task = tokio::spawn(async move {
            let mut buf = [0u8; 1024];
            for _ in 0..3 {
                if let Ok((n, from)) = server.recv_from(&mut buf).await {
                    let _ = handle_probe_datagram(&server, &buf[..n], from).await;
                }
            }
        });
        let (_info, rtt_ms) = probe_udp_host_info(addr, Duration::from_millis(300))
            .await
            .expect("loopback multi-sample UDP probe must succeed");
        assert!(
            (0.0..100.0).contains(&rtt_ms),
            "unexpected loopback RTT: {rtt_ms}ms"
        );
        let _ = echo_task.await;
    }
}
