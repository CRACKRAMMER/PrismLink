use std::collections::{BTreeMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use prismlink_protocol::{NodeId, ProbeHostInfo, ProbePacket, UdpPacketType};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

use crate::NetError;
use crate::discovery::{
    CandidateEndpoint, DEFAULT_TCP_PORT, DEFAULT_UDP_PORT, DiscoveredRecord, DiscoveryProvider,
    EndpointSource,
};
use crate::tailscale::parse_http_response_body;

/// A local ZeroTier virtual network detected via ZeroTier One local service (`127.0.0.1:9993`)
/// or OS `zt*` network interfaces.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ZeroTierLocalNetwork {
    pub network_id: String,
    pub name: String,
    pub iface_name: Option<String>,
    /// Assigned local IPv4 addresses with CIDR prefix length (`(ip, prefix_len)`).
    pub assigned_ipv4: Vec<(Ipv4Addr, u8)>,
}

#[derive(Debug, Deserialize)]
struct RawZtNetwork {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default, rename = "portDeviceName")]
    port_device_name: String,
    #[serde(default, rename = "assignedAddresses")]
    assigned_addresses: Vec<String>,
}

/// Parse ZeroTier One local API `GET /network` JSON into structured local virtual networks.
pub fn parse_zerotier_networks_json(json: &str) -> Result<Vec<ZeroTierLocalNetwork>, NetError> {
    let raw: Vec<RawZtNetwork> = serde_json::from_str(json)
        .map_err(|e| NetError::TailscaleApi(format!("invalid ZeroTier /network JSON: {e}")))?;
    let mut out = Vec::new();
    for net in raw {
        let mut assigned_ipv4 = Vec::new();
        for cidr in net.assigned_addresses {
            if let Some(parsed) = parse_ipv4_cidr(&cidr) {
                assigned_ipv4.push(parsed);
            }
        }
        if assigned_ipv4.is_empty() {
            continue;
        }
        out.push(ZeroTierLocalNetwork {
            network_id: net.id,
            name: net.name,
            iface_name: (!net.port_device_name.trim().is_empty()).then_some(net.port_device_name),
            assigned_ipv4,
        });
    }
    Ok(out)
}

pub fn parse_ipv4_cidr(cidr: &str) -> Option<(Ipv4Addr, u8)> {
    let (ip_str, prefix_str) = cidr.trim().split_once('/')?;
    let ip: Ipv4Addr = ip_str.parse().ok()?;
    let prefix: u8 = prefix_str.parse().ok()?;
    if prefix == 0 || prefix > 32 {
        return None;
    }
    Some((ip, prefix))
}

/// Compute the directed IPv4 broadcast address for `(ip, prefix_len)`.
/// Returns `None` for `/31` or `/32` point-to-point/host masks.
pub fn compute_ipv4_broadcast(ip: Ipv4Addr, prefix_len: u8) -> Option<Ipv4Addr> {
    if prefix_len == 0 || prefix_len >= 31 {
        return None;
    }
    let mask = !0u32 << (32 - u32::from(prefix_len));
    let bcast = u32::from(ip) | !mask;
    Some(Ipv4Addr::from(bcast))
}

/// Returns `true` if `candidate` belongs to the IPv4 subnet `(net_ip, prefix_len)`.
pub fn ipv4_in_cidr(candidate: Ipv4Addr, net_ip: Ipv4Addr, prefix_len: u8) -> bool {
    if prefix_len == 0 || prefix_len > 32 {
        return false;
    }
    let mask = if prefix_len == 32 {
        !0u32
    } else {
        !0u32 << (32 - u32::from(prefix_len))
    };
    (u32::from(candidate) & mask) == (u32::from(net_ip) & mask)
}

/// Parse Linux `/proc/net/arp` contents and return active neighbor IPv4 addresses matching `zt*`
/// interfaces or any joined ZeroTier subnet.
pub fn parse_linux_proc_arp_for_zerotier(
    arp_contents: &str,
    networks: &[ZeroTierLocalNetwork],
) -> Vec<Ipv4Addr> {
    let self_ips: HashSet<Ipv4Addr> = networks
        .iter()
        .flat_map(|n| n.assigned_ipv4.iter().map(|(ip, _)| *ip))
        .collect();
    let iface_names: HashSet<&str> = networks
        .iter()
        .filter_map(|n| n.iface_name.as_deref())
        .collect();
    let mut out = Vec::new();
    for line in arp_contents.lines().skip(1) {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 6 {
            continue;
        }
        // Flags column (`0x0` = incomplete/failed entry; `0x2` = complete).
        if cols[2] == "0x0" {
            continue;
        }
        let Ok(ip) = cols[0].parse::<Ipv4Addr>() else {
            continue;
        };
        if self_ips.contains(&ip) || ip.is_loopback() || ip.is_unspecified() {
            continue;
        }
        let dev = cols[5];
        let matches_dev = dev.starts_with("zt") || iface_names.contains(dev);
        let matches_cidr = networks
            .iter()
            .flat_map(|n| n.assigned_ipv4.iter())
            .any(|&(net_ip, prefix)| ipv4_in_cidr(ip, net_ip, prefix));
        if (matches_dev || matches_cidr) && !out.contains(&ip) {
            out.push(ip);
        }
    }
    out
}

fn candidate_authtoken_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Ok(custom) = std::env::var("ZEROTIER_AUTH_TOKEN_FILE")
        && !custom.trim().is_empty()
    {
        paths.push(PathBuf::from(custom.trim()));
    }
    #[cfg(target_os = "linux")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            paths.push(PathBuf::from(home).join(".zeroTierOneAuthToken"));
        }
        paths.push(PathBuf::from("/var/lib/zerotier-one/authtoken.secret"));
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            paths.push(
                PathBuf::from(home)
                    .join("Library/Application Support/ZeroTier/One/authtoken.secret"),
            );
        }
        paths.push(PathBuf::from(
            "/Library/Application Support/ZeroTier/One/authtoken.secret",
        ));
    }
    #[cfg(target_os = "windows")]
    {
        if let Some(pd) = std::env::var_os("ProgramData") {
            paths.push(PathBuf::from(pd).join("ZeroTier\\One\\authtoken.secret"));
        }
        if let Some(la) = std::env::var_os("LOCALAPPDATA") {
            paths.push(PathBuf::from(la).join("ZeroTier\\authtoken.secret"));
        }
    }
    paths
}

fn read_local_authtoken() -> Option<String> {
    for p in candidate_authtoken_paths() {
        if let Ok(raw) = std::fs::read_to_string(&p) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && trimmed.len() <= 256 {
                return Some(trimmed.to_owned());
            }
        }
    }
    None
}

/// Detect joined ZeroTier networks via local ZeroTier One service (`127.0.0.1:9993/network`),
/// automatically falling back to inspecting local `zt*` OS interfaces when `authtoken.secret`
/// is unreadable by unprivileged users.
pub async fn detect_local_zerotier_networks() -> Vec<ZeroTierLocalNetwork> {
    if let Some(token) = read_local_authtoken()
        && let Ok(nets) = query_local_zerotier_service(&token).await
        && !nets.is_empty()
    {
        return nets;
    }
    detect_zerotier_interfaces_fallback()
}

/// Return all local ZeroTier IPv4 addresses belonging to THIS host (for self-host filtering).
pub async fn collect_local_zerotier_ips() -> Vec<IpAddr> {
    detect_local_zerotier_networks()
        .await
        .into_iter()
        .flat_map(|n| n.assigned_ipv4.into_iter().map(|(ip, _)| IpAddr::V4(ip)))
        .collect()
}

async fn query_local_zerotier_service(token: &str) -> Result<Vec<ZeroTierLocalNetwork>, NetError> {
    const ZT_TIMEOUT: Duration = Duration::from_millis(450);
    const ZT_MAX_BYTES: u64 = 256 * 1024;

    let deadline = tokio::time::Instant::now() + ZT_TIMEOUT;
    let mut stream = tokio::time::timeout_at(deadline, TcpStream::connect("127.0.0.1:9993"))
        .await
        .map_err(|_| NetError::TailscaleApi("ZeroTier local service connect timed out".into()))??;

    let req = format!(
        "GET /network HTTP/1.1\r\nHost: 127.0.0.1:9993\r\nX-ZT1-Auth: {token}\r\nConnection: close\r\n\r\n"
    );
    tokio::time::timeout_at(deadline, stream.write_all(req.as_bytes()))
        .await
        .map_err(|_| NetError::TailscaleApi("ZeroTier local service write timed out".into()))??;

    let mut resp = Vec::new();
    tokio::time::timeout_at(
        deadline,
        stream.take(ZT_MAX_BYTES + 1).read_to_end(&mut resp),
    )
    .await
    .map_err(|_| NetError::TailscaleApi("ZeroTier local service read timed out".into()))??;
    if resp.len() as u64 > ZT_MAX_BYTES {
        return Err(NetError::TailscaleApi(
            "ZeroTier local service response exceeded 256 KiB cap".into(),
        ));
    }
    let body = parse_http_response_body(&resp)?;
    parse_zerotier_networks_json(&body)
}

#[cfg(unix)]
fn detect_zerotier_interfaces_fallback() -> Vec<ZeroTierLocalNetwork> {
    use std::ffi::CStr;

    let mut by_iface: BTreeMap<String, Vec<(Ipv4Addr, u8)>> = BTreeMap::new();
    unsafe {
        let mut ifap: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut ifap) != 0 || ifap.is_null() {
            return Vec::new();
        }
        let mut cur = ifap;
        while !cur.is_null() {
            let ifa = &*cur;
            if !ifa.ifa_name.is_null() && !ifa.ifa_addr.is_null() {
                let name = CStr::from_ptr(ifa.ifa_name).to_string_lossy();
                let is_up = (ifa.ifa_flags as i32 & libc::IFF_UP) != 0;
                if is_up
                    && name.to_ascii_lowercase().starts_with("zt")
                    && i32::from((*ifa.ifa_addr).sa_family) == libc::AF_INET
                {
                    let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                    let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                    let prefix_len = if !ifa.ifa_netmask.is_null()
                        && i32::from((*ifa.ifa_netmask).sa_family) == libc::AF_INET
                    {
                        let mask_sin = &*(ifa.ifa_netmask as *const libc::sockaddr_in);
                        u32::from_be(mask_sin.sin_addr.s_addr).leading_ones() as u8
                    } else {
                        24
                    };
                    if !ip.is_loopback() && !ip.is_unspecified() && prefix_len > 0 {
                        by_iface
                            .entry(name.into_owned())
                            .or_default()
                            .push((ip, prefix_len));
                    }
                }
            }
            cur = ifa.ifa_next;
        }
        libc::freeifaddrs(ifap);
    }

    by_iface
        .into_iter()
        .map(|(iface, assigned_ipv4)| ZeroTierLocalNetwork {
            network_id: iface.clone(),
            name: format!("ZeroTier ({iface})"),
            iface_name: Some(iface),
            assigned_ipv4,
        })
        .collect()
}

#[cfg(not(unix))]
fn detect_zerotier_interfaces_fallback() -> Vec<ZeroTierLocalNetwork> {
    Vec::new()
}

fn collect_zerotier_neighbor_ips(networks: &[ZeroTierLocalNetwork]) -> Vec<Ipv4Addr> {
    #[cfg(target_os = "linux")]
    {
        if let Ok(arp) = std::fs::read_to_string("/proc/net/arp") {
            return parse_linux_proc_arp_for_zerotier(&arp, networks);
        }
    }
    let _ = networks;
    Vec::new()
}

/// Zero-configuration local ZeroTier discovery provider.
///
/// Uses the local ZeroTier One service (`127.0.0.1:9993`) or OS `zt*` interfaces to discover
/// joined virtual networks, sends a single anti-amplification discovery `ProbePing` (`>= 192B`)
/// over ZeroTier L2 subnet broadcast + active neighbor cache entries, and collects real `HostID`
/// replies from PrismLink hosts on those virtual networks without touching physical LAN mDNS or
/// requiring any cloud ZeroTier Central API token.
pub struct ZeroTierDiscoveryProvider {
    browse_timeout: Duration,
    udp_port: u16,
}

impl ZeroTierDiscoveryProvider {
    pub fn new(browse_timeout: Duration) -> Self {
        Self {
            browse_timeout,
            udp_port: DEFAULT_UDP_PORT,
        }
    }

    pub fn with_udp_port(mut self, udp_port: u16) -> Self {
        self.udp_port = udp_port;
        self
    }
}

#[async_trait]
impl DiscoveryProvider for ZeroTierDiscoveryProvider {
    fn provider_name(&self) -> &'static str {
        "zerotier-local"
    }

    async fn discover(&self) -> Result<Vec<DiscoveredRecord>, NetError> {
        let networks = detect_local_zerotier_networks().await;
        if networks.is_empty() {
            return Ok(Vec::new());
        }

        let self_ips: HashSet<Ipv4Addr> = networks
            .iter()
            .flat_map(|n| n.assigned_ipv4.iter().map(|(ip, _)| *ip))
            .collect();
        let neighbors = collect_zerotier_neighbor_ips(&networks);
        let udp_port = self.udp_port;
        let timeout = self
            .browse_timeout
            .clamp(Duration::from_millis(200), Duration::from_millis(600));

        let mut join_set = tokio::task::JoinSet::new();
        for (idx, (local_ip, prefix_len)) in networks
            .iter()
            .flat_map(|n| n.assigned_ipv4.iter().copied())
            .enumerate()
        {
            let bcast = compute_ipv4_broadcast(local_ip, prefix_len);
            let sub_neighbors: Vec<Ipv4Addr> = neighbors
                .iter()
                .copied()
                .filter(|&nip| ipv4_in_cidr(nip, local_ip, prefix_len))
                .collect();
            let self_ips_clone = self_ips.clone();

            join_set.spawn(async move {
                probe_zerotier_subnet(
                    local_ip,
                    bcast,
                    sub_neighbors,
                    self_ips_clone,
                    udp_port,
                    idx as u64 + 1,
                    timeout,
                )
                .await
            });
        }

        let mut by_host: BTreeMap<NodeId, DiscoveredRecord> = BTreeMap::new();
        while let Some(joined) = join_set.join_next().await {
            if let Ok(hits) = joined {
                for (ip, info) in hits {
                    let tcp_port = if info.tcp_port > 0 {
                        info.tcp_port
                    } else {
                        DEFAULT_TCP_PORT
                    };
                    let ep = CandidateEndpoint {
                        source: EndpointSource::ZeroTier,
                        tcp_addr: SocketAddr::new(ip, tcp_port),
                        udp_addr: SocketAddr::new(ip, udp_port),
                        tailscale_derp_region: None,
                    };
                    let entry = by_host
                        .entry(info.host_id)
                        .or_insert_with(|| DiscoveredRecord {
                            host_id: info.host_id,
                            display_name: if info.display_name.trim().is_empty() {
                                format!("ZeroTier-{ip}")
                            } else {
                                info.display_name.clone()
                            },
                            platform_os: info.platform_os.clone(),
                            wol_mac: None,
                            endpoints: Vec::new(),
                        });
                    if !entry.endpoints.contains(&ep) {
                        entry.endpoints.push(ep);
                    }
                }
            }
        }

        Ok(by_host.into_values().collect())
    }
}

async fn probe_zerotier_subnet(
    local_ip: Ipv4Addr,
    bcast_ip: Option<Ipv4Addr>,
    neighbors: Vec<Ipv4Addr>,
    self_ips: HashSet<Ipv4Addr>,
    udp_port: u16,
    nonce_seed: u64,
    timeout: Duration,
) -> Vec<(IpAddr, ProbeHostInfo)> {
    let bind_addr = SocketAddr::V4(SocketAddrV4::new(local_ip, 0));
    let Ok(sock) = UdpSocket::bind(bind_addr).await else {
        return Vec::new();
    };
    let _ = sock.set_broadcast(true);

    let nonce = 0x5A54_0000_0000_0000u64 | (nonce_seed << 32) | u64::from(rand::random::<u32>());
    let ping = ProbePacket::encode_discovery_ping(nonce, 0);

    if let Some(bcast) = bcast_ip {
        let _ = sock
            .send_to(&ping, SocketAddr::V4(SocketAddrV4::new(bcast, udp_port)))
            .await;
    }
    for nip in neighbors.into_iter().take(64) {
        let _ = sock
            .send_to(&ping, SocketAddr::V4(SocketAddrV4::new(nip, udp_port)))
            .await;
    }

    let deadline = Instant::now() + timeout;
    let mut buf = [0u8; 512];
    let mut hits: Vec<(IpAddr, ProbeHostInfo)> = Vec::new();
    let mut seen_ips: HashSet<IpAddr> = HashSet::new();

    while let Some(rem) = deadline.checked_duration_since(Instant::now()) {
        match tokio::time::timeout(rem, sock.recv_from(&mut buf)).await {
            Ok(Ok((n, from))) => {
                if let IpAddr::V4(v4) = from.ip()
                    && self_ips.contains(&v4)
                {
                    continue;
                }
                let Ok(pkt) = ProbePacket::decode(&buf[..n]) else {
                    continue;
                };
                if pkt.pkt_type != UdpPacketType::ProbePong || pkt.probe_nonce != nonce {
                    continue;
                }
                if let Some(info) = ProbeHostInfo::decode_from_pong(&buf[..n])
                    && seen_ips.insert(from.ip())
                {
                    hits.push((from.ip(), info));
                }
            }
            _ => break,
        }
    }

    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zerotier_network_json_and_cidr_broadcast_math() {
        let sample = r#"[
            {
                "id": "8056c2e21c000001",
                "name": "HomeMesh",
                "portDeviceName": "ztdiyvnw5v",
                "assignedAddresses": ["10.147.20.12/24", "fc12::1/40"]
            }
        ]"#;
        let nets = parse_zerotier_networks_json(sample).unwrap();
        assert_eq!(nets.len(), 1);
        assert_eq!(nets[0].iface_name.as_deref(), Some("ztdiyvnw5v"));
        assert_eq!(
            nets[0].assigned_ipv4,
            vec![(Ipv4Addr::new(10, 147, 20, 12), 24)]
        );
        assert_eq!(
            compute_ipv4_broadcast(Ipv4Addr::new(10, 147, 20, 12), 24),
            Some(Ipv4Addr::new(10, 147, 20, 255))
        );
        assert_eq!(
            compute_ipv4_broadcast(Ipv4Addr::new(172, 22, 10, 5), 16),
            Some(Ipv4Addr::new(172, 22, 255, 255))
        );
        assert_eq!(compute_ipv4_broadcast(Ipv4Addr::new(10, 0, 0, 1), 32), None);
        assert!(ipv4_in_cidr(
            Ipv4Addr::new(10, 147, 20, 99),
            Ipv4Addr::new(10, 147, 20, 12),
            24
        ));
        assert!(!ipv4_in_cidr(
            Ipv4Addr::new(10, 147, 21, 99),
            Ipv4Addr::new(10, 147, 20, 12),
            24
        ));
    }

    #[test]
    fn linux_proc_arp_extracts_active_zerotier_neighbors_only() {
        let nets = vec![ZeroTierLocalNetwork {
            network_id: "8056c2e21c000001".into(),
            name: "HomeMesh".into(),
            iface_name: Some("ztdiyvnw5v".into()),
            assigned_ipv4: vec![(Ipv4Addr::new(10, 147, 20, 12), 24)],
        }];
        let arp = "\
IP address       HW type     Flags       HW address            Mask     Device
192.168.1.1      0x1         0x2         aa:bb:cc:dd:ee:ff     *        enp4s0
10.147.20.12     0x1         0x2         11:22:33:44:55:66     *        ztdiyvnw5v
10.147.20.42     0x1         0x2         22:33:44:55:66:77     *        ztdiyvnw5v
10.147.20.99     0x1         0x0         00:00:00:00:00:00     *        ztdiyvnw5v
";
        let peers = parse_linux_proc_arp_for_zerotier(arp, &nets);
        assert_eq!(peers, vec![Ipv4Addr::new(10, 147, 20, 42)]);
    }
}
