//! Refresh a failed LAN route only for a previously authenticated session.
use super::*;
use prismlink_net::{DiscoveredRecord, DiscoveryProvider, MdnsDiscoveryProvider, SelectedPath};

pub(super) async fn select_path(
    options: &ConnectOptions,
    candidates: &mut Vec<CandidateEndpoint>,
    refresh: &mut Option<NodeId>,
) -> Result<SelectedPath, prismlink_net::NetError> {
    let prober =
        PathProber::new(Duration::from_millis(350)).with_expected_host_id(options.expected_host_id);
    let selection = prober
        .probe_and_select_with_preference(candidates, options.preferred_ip)
        .await;
    if selection.is_ok() {
        return selection;
    }
    let Some(id) = refresh.take() else {
        return selection;
    };

    // Discovery supplies addresses only. Use the same identity for the UDP
    // samples and the subsequent pinned TLS handshake, including TCP fallback.
    let start = candidates.len();
    discover(id, candidates).await;
    if start == candidates.len() {
        return selection;
    }
    prober
        .probe_and_select_with_preference(&candidates[start..], options.preferred_ip)
        .await
}

async fn discover(id: NodeId, candidates: &mut Vec<CandidateEndpoint>) {
    let browser = MdnsDiscoveryProvider::new(Duration::from_millis(800));
    if let Ok(records) = browser.discover().await {
        append_addresses(id, candidates, records);
    }
}

// A valid UDP reply doesn't guarantee that the saved TCP port still serves
// this Host. Give the saved paths a head start, then race any fresh addresses
// against them within the same deadline. Only one browse per reconnect.
pub(super) async fn connect_tcp(
    ordered: &[CandidateEndpoint],
    budget: Duration,
    verify: Option<&TlsConnector>,
    refresh: Option<NodeId>,
) -> std::io::Result<(CandidateEndpoint, ControlSocket)> {
    let direct = connect_tcp_candidates(ordered, budget, verify);
    let (Some(id), Some(connector)) = (refresh, verify) else {
        return direct.await;
    };
    let deadline = tokio::time::Instant::now() + budget;
    let fallback = async {
        let mut all = ordered.to_vec();
        discover(id, &mut all).await;
        let mut fresh: Vec<CandidateEndpoint> = Vec::new();
        for ep in all.into_iter().skip(ordered.len()) {
            if !ordered
                .iter()
                .chain(&fresh)
                .any(|old| old.tcp_addr == ep.tcp_addr)
            {
                fresh.push(ep);
            }
        }
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        connect_tcp_candidates(&fresh, left, Some(connector)).await
    };
    tokio::time::timeout_at(deadline, first_verified(direct, fallback))
        .await
        .map_err(|_| std::io::Error::from(std::io::ErrorKind::TimedOut))?
}

async fn first_verified<T>(
    direct: impl Future<Output = std::io::Result<T>>,
    fallback: impl Future<Output = std::io::Result<T>>,
) -> std::io::Result<T> {
    tokio::pin!(direct, fallback);
    match tokio::time::timeout(Duration::from_millis(350), &mut direct).await {
        Ok(Ok(winner)) => return Ok(winner),
        Ok(Err(original)) => return fallback.await.map_err(|_| original),
        Err(_) => {}
    }
    tokio::select! {
        result = &mut direct => match result {
            Ok(winner) => Ok(winner),
            Err(original) => fallback.await.map_err(|_| original),
        },
        result = &mut fallback => match result {
            Ok(winner) => Ok(winner),
            Err(_) => direct.await,
        },
    }
}

fn local_address(addr: SocketAddr) -> bool {
    let ip = addr.ip().to_canonical();
    prismlink_net::is_usable_mdns_ip(ip)
        && prismlink_net::prober::is_rfc1918_lan_ip(ip)
        && !prismlink_net::prober::is_tailscale_cgnat_ip(ip)
}

pub(super) fn resume_lan_peer(options: &ConnectOptions) -> Option<NodeId> {
    if options.resume_session_id == 0
        || options.resume_token.len() != 32
        || !options.candidates.iter().any(|ep| {
            matches!(
                ep.source,
                EndpointSource::LanMdns | EndpointSource::StaticManual
            ) && local_address(ep.tcp_addr)
        })
    {
        return None;
    }
    options.expected_host_id
}

fn append_addresses(
    id: NodeId,
    candidates: &mut Vec<CandidateEndpoint>,
    records: Vec<DiscoveredRecord>,
) {
    let mut added = 0;
    for ep in records
        .into_iter()
        .filter(|r| r.host_id == id)
        .flat_map(|r| r.endpoints)
    {
        if ep.source != EndpointSource::LanMdns
            || ep.tcp_addr.ip() != ep.udp_addr.ip()
            || !local_address(ep.tcp_addr)
            || ep.tcp_addr.port() == 0
            || ep.udp_addr.port() == 0
            || candidates
                .iter()
                .any(|old| old.tcp_addr == ep.tcp_addr && old.udp_addr == ep.udp_addr)
        {
            continue;
        }
        candidates.push(ep);
        added += 1;
        // Bound the number of concurrent probes contributed by untrusted advertisements.
        if added == 8 {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lan(ip: &str) -> CandidateEndpoint {
        let ip = ip.parse().unwrap();
        CandidateEndpoint {
            source: EndpointSource::LanMdns,
            tcp_addr: SocketAddr::new(ip, 48989),
            udp_addr: SocketAddr::new(ip, 48990),
            tailscale_derp_region: None,
        }
    }

    #[tokio::test]
    async fn tcp_refresh_only_runs_when_needed_and_keeps_both_paths_live() {
        let saved = async { Ok(1) };
        let never = async { panic!("working route must skip discovery") };
        assert_eq!(first_verified(saved, never).await.unwrap(), 1);

        let refused = async { Err(std::io::ErrorKind::ConnectionRefused.into()) };
        assert_eq!(first_verified(refused, async { Ok(2) }).await.unwrap(), 2);

        let stalled = std::future::pending();
        let winner = tokio::time::timeout(
            Duration::from_secs(2),
            first_verified(stalled, async { Ok(3) }),
        )
        .await;
        assert_eq!(winner.unwrap().unwrap(), 3);

        let slow = async {
            tokio::time::sleep(Duration::from_millis(400)).await;
            Ok(4)
        };
        let empty = async { Err(std::io::ErrorKind::AddrNotAvailable.into()) };
        assert_eq!(first_verified(slow, empty).await.unwrap(), 4);
    }

    #[test]
    fn discovery_is_limited_to_pinned_lan_resume() {
        let host = NodeId::from_bytes([7; 16]);
        let mut opts =
            ConnectOptions::direct_lan(lan("192.168.9.2").tcp_addr, 48990, ScenePreset::FpsEsports);
        opts.expected_host_id = Some(host);
        assert_eq!(resume_lan_peer(&opts), None);
        opts.resume_session_id = 5;
        opts.resume_token = vec![7; 32];
        assert_eq!(resume_lan_peer(&opts), Some(host));
        opts.expected_host_id = None;
        assert_eq!(resume_lan_peer(&opts), None);
        opts.expected_host_id = Some(host);
        opts.candidates[0].source = EndpointSource::ZeroTier;
        assert_eq!(resume_lan_peer(&opts), None);
        opts.candidates.clear();
        opts.relay_server = Some("192.168.9.9:9000".into());
        assert_eq!(resume_lan_peer(&opts), None);
    }

    #[test]
    fn only_same_host_local_candidates_are_added_once() {
        let target = NodeId::from_bytes([4; 16]);
        let old = lan("192.168.5.1");
        let mut candidates = vec![old.clone()];
        let new = lan("192.168.5.2");
        let mut changed_port = old.clone();
        changed_port.udp_addr.set_port(49990);
        let record = |host_id, endpoints| DiscoveredRecord {
            host_id,
            endpoints,
            display_name: "Same name".into(),
            platform_os: "linux".into(),
            wol_mac: None,
        };
        let mut mixed = lan("192.168.5.4");
        mixed.udp_addr = new.udp_addr;
        append_addresses(
            target,
            &mut candidates,
            vec![
                record(NodeId::from_bytes([5; 16]), vec![lan("192.168.5.3")]),
                record(
                    target,
                    vec![
                        old.clone(),
                        new.clone(),
                        new.clone(),
                        mixed,
                        lan("127.0.0.1"),
                        lan("100.64.0.1"),
                        lan("::ffff:127.0.0.1"),
                        lan("203.0.113.8"),
                        lan("fd7a:115c:a1e0::1"),
                        changed_port.clone(),
                    ],
                ),
            ],
        );
        assert_eq!(candidates, vec![old, new, changed_port]);
    }
}
