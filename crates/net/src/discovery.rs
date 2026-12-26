use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent, ServiceInfo};
use prismlink_protocol::NodeId;
use serde::{Deserialize, Serialize};

use crate::NetError;
use crate::tailscale::TailscaleLocalApi;

pub const PRISMLINK_MDNS_SERVICE_TYPE: &str = "_prismlink._tcp.local.";
/// Dedicated mDNS service type for PrismLink 2.0 persistent collaboration peers (TCP 48990).
pub const PRISMLINK_PEER_MDNS_SERVICE_TYPE: &str = "_prismlink-peer._tcp.local.";
/// Default PrismLink control and media ports (48989/48990) chosen to avoid conflicts with other streaming tools.
pub const DEFAULT_TCP_PORT: u16 = 48989;
pub const DEFAULT_UDP_PORT: u16 = 48990;

/// Discovered collaboration peer over LAN mDNS (`_prismlink-peer._tcp.local.`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredPeerRecord {
    pub device_id: NodeId,
    pub display_name: String,
    pub platform_os: String,
    pub peer_port: u16,
    pub addresses: Vec<IpAddr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EndpointSource {
    LanMdns,
    Tailscale,
    ZeroTier,
    RelayP2p,
    RelayTunnel,
    StaticManual,
}

/// A single network candidate reaching a `HostID` (TCP control port + UDP media/probe port).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CandidateEndpoint {
    pub source: EndpointSource,
    pub tcp_addr: SocketAddr,
    pub udp_addr: SocketAddr,
    /// Populated when Tailscale LocalAPI indicates this peer is currently relayed through DERP.
    pub tailscale_derp_region: Option<String>,
}

/// Record returned by an individual `DiscoveryProvider`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredRecord {
    pub host_id: NodeId,
    pub display_name: String,
    pub platform_os: String,
    pub wol_mac: Option<[u8; 6]>,
    pub endpoints: Vec<CandidateEndpoint>,
}

/// Aggregated Host view merging all candidate paths for a single `HostID`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredHost {
    pub host_id: NodeId,
    pub display_name: String,
    pub platform_os: String,
    pub wol_mac: Option<[u8; 6]>,
    pub endpoints: Vec<CandidateEndpoint>,
}

/// Pluggable discovery provider trait (mDNS, Tailscale LocalAPI, Static IP, etc.).
#[async_trait]
pub trait DiscoveryProvider: Send + Sync {
    fn provider_name(&self) -> &'static str;
    async fn discover(&self) -> Result<Vec<DiscoveredRecord>, NetError>;
}

/// Aggregates all registered `DiscoveryProvider`s into `HostID`-deduplicated `DiscoveredHost` entries.
pub struct DiscoveryAggregator {
    providers: Vec<Arc<dyn DiscoveryProvider>>,
}

impl Default for DiscoveryAggregator {
    fn default() -> Self {
        Self::new()
    }
}

impl DiscoveryAggregator {
    pub fn new() -> Self {
        Self {
            providers: Vec::new(),
        }
    }

    pub fn add_provider(&mut self, provider: Arc<dyn DiscoveryProvider>) {
        self.providers.push(provider);
    }

    /// Run all providers concurrently and merge endpoints sharing the same `HostID`.
    pub async fn discover_all(&self) -> Vec<DiscoveredHost> {
        let mut by_host: BTreeMap<NodeId, DiscoveredHost> = BTreeMap::new();
        let mut join_set = tokio::task::JoinSet::new();

        for provider in &self.providers {
            let p = Arc::clone(provider);
            join_set.spawn(async move { p.discover().await });
        }

        while let Some(res) = join_set.join_next().await {
            if let Ok(Ok(records)) = res {
                Self::merge_records(&mut by_host, records);
            }
        }

        by_host.into_values().collect()
    }

    /// Pure deterministic merge helper (ideal for unit testing aggregation without live sockets).
    pub fn merge_records(
        by_host: &mut BTreeMap<NodeId, DiscoveredHost>,
        records: Vec<DiscoveredRecord>,
    ) {
        for rec in records {
            let entry = by_host
                .entry(rec.host_id)
                .or_insert_with(|| DiscoveredHost {
                    host_id: rec.host_id,
                    display_name: rec.display_name.clone(),
                    platform_os: rec.platform_os.clone(),
                    wol_mac: rec.wol_mac,
                    endpoints: Vec::new(),
                });

            if entry.wol_mac.is_none() && rec.wol_mac.is_some() {
                entry.wol_mac = rec.wol_mac;
            }
            if entry.display_name.is_empty() && !rec.display_name.is_empty() {
                entry.display_name = rec.display_name;
            }
            if entry.platform_os.is_empty() && !rec.platform_os.is_empty() {
                entry.platform_os = rec.platform_os;
            }

            for ep in rec.endpoints {
                if !entry.endpoints.contains(&ep) {
                    entry.endpoints.push(ep);
                }
            }
        }
    }
}

/// Manual static IP / hostname provider.
pub struct StaticHostProvider {
    records: Vec<DiscoveredRecord>,
}

impl StaticHostProvider {
    pub fn new(records: Vec<DiscoveredRecord>) -> Self {
        Self { records }
    }
}

#[async_trait]
impl DiscoveryProvider for StaticHostProvider {
    fn provider_name(&self) -> &'static str {
        "static-manual"
    }

    async fn discover(&self) -> Result<Vec<DiscoveredRecord>, NetError> {
        Ok(self.records.clone())
    }
}

/// Tailscale LocalAPI provider discovering `100.x` / `fd7a::` peers along with direct-vs-DERP status.
pub struct TailscaleDiscoveryProvider {
    api: TailscaleLocalApi,
    default_tcp_port: u16,
    default_udp_port: u16,
    /// Optional mapping from Tailscale peer DNS/hostname to known paired `HostID`.
    known_peer_ids: BTreeMap<String, NodeId>,
}

impl TailscaleDiscoveryProvider {
    pub fn new(api: TailscaleLocalApi) -> Self {
        Self {
            api,
            default_tcp_port: DEFAULT_TCP_PORT,
            default_udp_port: DEFAULT_UDP_PORT,
            known_peer_ids: BTreeMap::new(),
        }
    }

    pub fn with_known_peer(mut self, host_name: impl Into<String>, host_id: NodeId) -> Self {
        self.known_peer_ids.insert(host_name.into(), host_id);
        self
    }
}

#[async_trait]
impl DiscoveryProvider for TailscaleDiscoveryProvider {
    fn provider_name(&self) -> &'static str {
        "tailscale-localapi"
    }

    async fn discover(&self) -> Result<Vec<DiscoveredRecord>, NetError> {
        let status = self.api.status().await?;
        let mut out = Vec::new();
        for peer in status.peers {
            if !peer.online || !peer.supports_host_daemon() {
                continue;
            }
            // Only emit Tailscale peers we can map to a HostID (paired or pre-known).
            let Some(&host_id) = self
                .known_peer_ids
                .get(&peer.host_name)
                .or_else(|| self.known_peer_ids.get(&peer.dns_name))
            else {
                continue;
            };
            let derp_region = peer.active_derp_region();
            let platform_os = peer.os.clone();
            let endpoints = peer
                .tailscale_ips
                .into_iter()
                .map(|ip| CandidateEndpoint {
                    source: EndpointSource::Tailscale,
                    tcp_addr: SocketAddr::new(ip, self.default_tcp_port),
                    udp_addr: SocketAddr::new(ip, self.default_udp_port),
                    tailscale_derp_region: derp_region.clone(),
                })
                .collect();
            out.push(DiscoveredRecord {
                host_id,
                display_name: peer.host_name,
                platform_os,
                wol_mac: None,
                endpoints,
            });
        }
        Ok(out)
    }
}

/// Pure-Rust LAN mDNS provider (`_prismlink._tcp.local.`) supporting both discovery and advertisement.
pub struct MdnsDiscoveryProvider {
    browse_timeout: Duration,
}

/// Returns `true` when `addr` is an IPv6 link-local address (`fe80::/10`) missing a kernel
/// interface scope ID (`scope_id == 0`), which fails `connect(2)` with `EINVAL` on Linux/Android.
pub fn is_unscoped_ipv6_link_local(addr: SocketAddr) -> bool {
    match addr {
        SocketAddr::V6(v6) => (v6.ip().segments()[0] & 0xffc0) == 0xfe80 && v6.scope_id() == 0,
        SocketAddr::V4(_) => false,
    }
}

/// Filter mDNS host addresses to routable LAN candidates:
/// excludes loopback, unspecified, multicast, IPv4 APIPA (`169.254/16`),
/// Tailscale CGNAT (`100.64/10`), and un-scoped IPv6 link-local (`fe80::/10`).
pub fn is_usable_mdns_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            let is_cgnat = o[0] == 100 && (64..=127).contains(&o[1]);
            !v4.is_loopback()
                && !v4.is_unspecified()
                && !v4.is_link_local()
                && !v4.is_broadcast()
                && !v4.is_multicast()
                && !is_cgnat
        }
        IpAddr::V6(v6) => {
            let is_link_local = (v6.segments()[0] & 0xffc0) == 0xfe80;
            !v6.is_loopback() && !v6.is_unspecified() && !v6.is_multicast() && !is_link_local
        }
    }
}

/// Deterministic preference order for mDNS/multi-candidate endpoints:
/// 1. `192.168.0.0/16` (most common physical home/office LANs)
/// 2. `10.0.0.0/8` (enterprise LANs; placed after 192.168/16 to avoid overlay VPN/ZeroTier shadowing)
/// 3. `172.16.0.0/12` (often Docker/WSL/proxy TUN interfaces such as 172.17–172.19)
/// 4. Tailscale CGNAT `100.64.0.0/10`
/// 5. Other IPv4
/// 6. Routable IPv6 (Global / ULA)
pub fn mdns_ip_sort_key(ip: IpAddr) -> (u8, IpAddr) {
    let tier = match ip {
        IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            if a == 192 && b == 168 {
                0
            } else if a == 10 {
                1
            } else if a == 172 && (16..=31).contains(&b) {
                2
            } else if a == 100 && (64..=127).contains(&b) {
                3
            } else {
                4
            }
        }
        IpAddr::V6(_) => 5,
    };
    (tier, ip)
}

/// Returns true for known virtual, container, bridge, or tunnel interface names.
pub fn is_virtual_or_tunnel_interface(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "lo"
        || lower.starts_with("tailscale")
        || lower.starts_with("tun")
        || lower.starts_with("tap")
        || lower.starts_with("utun")
        || lower.starts_with("virbr")
        || lower.starts_with("docker")
        || lower.starts_with("br-")
        || lower.starts_with("veth")
        || lower.starts_with("podman")
        || lower.starts_with("cni")
        || lower.starts_with("flannel")
        || lower.starts_with("kube")
        || lower.starts_with("waydroid")
        || lower.starts_with("wg")
        || lower.starts_with("zt")
        || lower.starts_with("vmnet")
        || lower.starts_with("vboxnet")
        || lower.starts_with("vethernet")
        || lower.starts_with("wsl")
}

/// RAII guard for a registered mDNS Host advertisement that explicitly sends an RFC 6762
/// TTL=0 Goodbye packet via `ServiceDaemon::unregister` before stopping the mDNS daemon so
/// macOS `mDNSResponder`, Avahi, and LAN routers immediately evict the offline host entry.
pub struct MdnsAdvertisementGuard {
    daemon: Option<ServiceDaemon>,
    service_fullname: String,
}

impl MdnsAdvertisementGuard {
    pub fn service_fullname(&self) -> &str {
        &self.service_fullname
    }

    /// Gracefully send RFC 6762 TTL=0 goodbye records and shut down the mDNS daemon.
    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        if let Some(daemon) = self.daemon.take() {
            if let Ok(unreg_rx) = daemon.unregister(&self.service_fullname) {
                let _ = unreg_rx.recv_timeout(Duration::from_millis(180));
            }
            if let Ok(shut_rx) = daemon.shutdown() {
                let _ = shut_rx.recv_timeout(Duration::from_millis(180));
            }
        }
    }
}

impl Drop for MdnsAdvertisementGuard {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

/// Process-wide singleton long-lived mDNS browser eliminating repeated `ServiceDaemon`
/// socket/thread churn on every discovery cycle while staying event-driven for arrivals & removals.
struct SharedMdnsBrowser {
    _daemon: ServiceDaemon,
    hosts: Arc<RwLock<HashMap<String, ServiceInfo>>>,
    peers: Arc<RwLock<HashMap<String, ServiceInfo>>>,
    started_at: Instant,
}

impl SharedMdnsBrowser {
    fn get() -> Result<&'static Self, NetError> {
        static BROWSER: OnceLock<Result<SharedMdnsBrowser, String>> = OnceLock::new();
        match BROWSER.get_or_init(Self::start) {
            Ok(b) => Ok(b),
            Err(e) => Err(NetError::Mdns(e.clone())),
        }
    }

    fn start() -> Result<Self, String> {
        let mdns = ServiceDaemon::new().map_err(|e| e.to_string())?;
        let host_rx = mdns
            .browse(PRISMLINK_MDNS_SERVICE_TYPE)
            .map_err(|e| e.to_string())?;
        let peer_rx = mdns
            .browse(PRISMLINK_PEER_MDNS_SERVICE_TYPE)
            .map_err(|e| e.to_string())?;
        let hosts = Arc::new(RwLock::new(HashMap::<String, ServiceInfo>::new()));
        let peers = Arc::new(RwLock::new(HashMap::<String, ServiceInfo>::new()));

        let hosts_bg = Arc::clone(&hosts);
        let _ = std::thread::Builder::new()
            .name("prismlink-mdns-hosts".into())
            .spawn(move || {
                while let Ok(ev) = host_rx.recv() {
                    match ev {
                        ServiceEvent::ServiceResolved(info) => {
                            let key = info.get_fullname().to_owned();
                            if let Ok(mut guard) = hosts_bg.write() {
                                guard.insert(key, info);
                            }
                        }
                        ServiceEvent::ServiceRemoved(_, fullname) => {
                            if let Ok(mut guard) = hosts_bg.write() {
                                guard.remove(&fullname);
                            }
                        }
                        _ => {}
                    }
                }
            });

        let peers_bg = Arc::clone(&peers);
        let _ = std::thread::Builder::new()
            .name("prismlink-mdns-peers".into())
            .spawn(move || {
                while let Ok(ev) = peer_rx.recv() {
                    match ev {
                        ServiceEvent::ServiceResolved(info) => {
                            let key = info.get_fullname().to_owned();
                            if let Ok(mut guard) = peers_bg.write() {
                                guard.insert(key, info);
                            }
                        }
                        ServiceEvent::ServiceRemoved(_, fullname) => {
                            if let Ok(mut guard) = peers_bg.write() {
                                guard.remove(&fullname);
                            }
                        }
                        _ => {}
                    }
                }
            });

        Ok(Self {
            _daemon: mdns,
            hosts,
            peers,
            started_at: Instant::now(),
        })
    }

    async fn await_initial_warmup(&self, timeout: Duration) {
        let warmup_cap = timeout.min(Duration::from_millis(500));
        let elapsed = self.started_at.elapsed();
        if elapsed < warmup_cap {
            tokio::time::sleep(warmup_cap - elapsed).await;
        }
    }

    fn snapshot_hosts(&self) -> Vec<ServiceInfo> {
        self.hosts
            .read()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default()
    }

    fn snapshot_peers(&self) -> Vec<ServiceInfo> {
        self.peers
            .read()
            .map(|g| g.values().cloned().collect())
            .unwrap_or_default()
    }
}

impl MdnsDiscoveryProvider {
    pub fn new(browse_timeout: Duration) -> Self {
        Self { browse_timeout }
    }

    /// Advertise a local PrismLink Host via mDNS (including optional WoL MAC in TXT records).
    pub fn advertise_host(
        host_id: NodeId,
        display_name: &str,
        platform_os: &str,
        tcp_port: u16,
        udp_port: u16,
        wol_mac: Option<[u8; 6]>,
    ) -> Result<MdnsAdvertisementGuard, NetError> {
        let mdns = ServiceDaemon::new().map_err(|e| NetError::Mdns(e.to_string()))?;
        // Disable IPv6 mDNS interfaces so `enable_addr_auto()` never publishes un-scoped
        // `fe80::/10` link-local AAAA records that fail `connect(2)` with `EINVAL` on clients.
        let _ = mdns.disable_interface(IfKind::IPv6);
        // Exclude virtual/TUN/overlay/down interfaces on Linux so mDNS only advertises real LAN
        // addresses (prevents unreachable TUN/ZeroTier/libvirt IPs from poisoning client discovery).
        #[cfg(target_os = "linux")]
        if let Ok(entries) = std::fs::read_dir("/sys/class/net") {
            let mut ifaces: Vec<(String, bool, bool)> = Vec::new();
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let path = entry.path();
                let is_physical = path.join("device").exists();
                let is_up = std::fs::read_to_string(path.join("operstate"))
                    .map(|s| s.trim().eq_ignore_ascii_case("up"))
                    .unwrap_or(false);
                ifaces.push((name, is_physical, is_up));
            }
            let has_physical_up = ifaces.iter().any(|(name, is_phys, is_up)| {
                *is_phys && *is_up && !is_virtual_or_tunnel_interface(name)
            });
            for (name, is_phys, is_up) in ifaces {
                let should_disable = if has_physical_up {
                    !is_phys || !is_up || is_virtual_or_tunnel_interface(&name)
                } else {
                    !is_up || is_virtual_or_tunnel_interface(&name)
                };
                if should_disable {
                    let _ = mdns.disable_interface(IfKind::Name(name));
                }
            }
        }
        let mut props = vec![
            ("host_id".to_owned(), host_id.to_string()),
            ("os".to_owned(), platform_os.to_owned()),
            ("udp_port".to_owned(), udp_port.to_string()),
            ("peer_port".to_owned(), "48990".to_owned()),
            ("ver".to_owned(), "1".to_owned()),
        ];
        if let Some(mac) = wol_mac {
            props.push(("wol_mac".to_owned(), format_mac(mac)));
        }
        let host_fqdn = format!("{}.local.", display_name.replace(' ', "-"));
        let service = ServiceInfo::new(
            PRISMLINK_MDNS_SERVICE_TYPE,
            display_name,
            &host_fqdn,
            "",
            tcp_port,
            props.as_slice(),
        )
        .map_err(|e| NetError::Mdns(e.to_string()))?
        .enable_addr_auto();
        let service_fullname = service.get_fullname().to_owned();

        mdns.register(service)
            .map_err(|e| NetError::Mdns(e.to_string()))?;
        Ok(MdnsAdvertisementGuard {
            daemon: Some(mdns),
            service_fullname,
        })
    }

    /// Advertise a local PrismLink collaboration peer daemon via mDNS (`_prismlink-peer._tcp.local.`)
    /// so paired devices automatically discover updated LAN IPs even when remote-control hosting is off.
    pub fn advertise_peer(
        device_id: NodeId,
        display_name: &str,
        platform_os: &str,
        peer_tcp_port: u16,
    ) -> Result<MdnsAdvertisementGuard, NetError> {
        let mdns = ServiceDaemon::new().map_err(|e| NetError::Mdns(e.to_string()))?;
        let _ = mdns.disable_interface(IfKind::IPv6);
        #[cfg(target_os = "linux")]
        if let Ok(entries) = std::fs::read_dir("/sys/class/net") {
            let mut ifaces: Vec<(String, bool, bool)> = Vec::new();
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                let path = entry.path();
                let is_physical = path.join("device").exists();
                let is_up = std::fs::read_to_string(path.join("operstate"))
                    .map(|s| s.trim().eq_ignore_ascii_case("up"))
                    .unwrap_or(false);
                ifaces.push((name, is_physical, is_up));
            }
            let has_physical_up = ifaces.iter().any(|(name, is_phys, is_up)| {
                *is_phys && *is_up && !is_virtual_or_tunnel_interface(name)
            });
            for (name, is_phys, is_up) in ifaces {
                let should_disable = if has_physical_up {
                    !is_phys || !is_up || is_virtual_or_tunnel_interface(&name)
                } else {
                    !is_up || is_virtual_or_tunnel_interface(&name)
                };
                if should_disable {
                    let _ = mdns.disable_interface(IfKind::Name(name));
                }
            }
        }
        let instance_name = format!(
            "{}-{}",
            display_name.trim().chars().take(40).collect::<String>(),
            &device_id.short_fingerprint()[..8.min(device_id.short_fingerprint().len())]
        );
        let host_fqdn = format!("prismlink-peer-{}.local.", device_id.short_fingerprint());
        let props = [
            ("device_id", device_id.to_string()),
            ("name", display_name.chars().take(64).collect()),
            ("os", platform_os.to_owned()),
            ("ver", "2".to_owned()),
        ];
        let prop_refs: Vec<(&str, &str)> = props.iter().map(|(k, v)| (*k, v.as_str())).collect();
        let service = ServiceInfo::new(
            PRISMLINK_PEER_MDNS_SERVICE_TYPE,
            &instance_name,
            &host_fqdn,
            "",
            peer_tcp_port,
            prop_refs.as_slice(),
        )
        .map_err(|e| NetError::Mdns(e.to_string()))?
        .enable_addr_auto();
        let service_fullname = service.get_fullname().to_owned();
        mdns.register(service)
            .map_err(|e| NetError::Mdns(e.to_string()))?;
        Ok(MdnsAdvertisementGuard {
            daemon: Some(mdns),
            service_fullname,
        })
    }

    /// Browse LAN mDNS for collaboration peers (`_prismlink-peer._tcp.local.`) and also fold
    /// Host advertisements (`_prismlink._tcp.local.`) as fallback IPs for matching `DeviceId`s.
    pub async fn discover_peers(timeout: Duration) -> Result<Vec<DiscoveredPeerRecord>, NetError> {
        let browser = SharedMdnsBrowser::get()?;
        browser.await_initial_warmup(timeout).await;
        let peer_infos = browser.snapshot_peers();
        let host_infos = browser.snapshot_hosts();

        let mut by_id: BTreeMap<NodeId, DiscoveredPeerRecord> = BTreeMap::new();
        for info in peer_infos {
            if let Some(id_str) = info.get_property_val_str("device_id")
                && let Ok(device_id) = id_str.parse::<NodeId>()
            {
                let mut ips: Vec<IpAddr> = info
                    .get_addresses()
                    .iter()
                    .copied()
                    .filter(|&ip| is_usable_mdns_ip(ip))
                    .collect();
                ips.sort_by_key(|&ip| mdns_ip_sort_key(ip));
                ips.dedup();
                if !ips.is_empty() {
                    let name = info
                        .get_property_val_str("name")
                        .unwrap_or_else(|| info.get_fullname())
                        .to_owned();
                    let os = info
                        .get_property_val_str("os")
                        .unwrap_or("unknown")
                        .to_owned();
                    let port = info.get_port();
                    let entry = by_id
                        .entry(device_id)
                        .or_insert_with(|| DiscoveredPeerRecord {
                            device_id,
                            display_name: name.clone(),
                            platform_os: os.clone(),
                            peer_port: if port == 0 { 48990 } else { port },
                            addresses: Vec::new(),
                        });
                    if port > 0 {
                        entry.peer_port = port;
                    }
                    for ip in ips {
                        if !entry.addresses.contains(&ip) {
                            entry.addresses.push(ip);
                        }
                    }
                    entry.addresses.sort_by_key(|&ip| mdns_ip_sort_key(ip));
                }
            }
        }
        for info in host_infos {
            if let Some(id_str) = info.get_property_val_str("host_id")
                && let Ok(device_id) = id_str.parse::<NodeId>()
            {
                let mut ips: Vec<IpAddr> = info
                    .get_addresses()
                    .iter()
                    .copied()
                    .filter(|&ip| is_usable_mdns_ip(ip))
                    .collect();
                ips.sort_by_key(|&ip| mdns_ip_sort_key(ip));
                ips.dedup();
                if !ips.is_empty() {
                    let peer_port = info
                        .get_property_val_str("peer_port")
                        .and_then(|v| v.parse::<u16>().ok())
                        .filter(|&p| p > 0)
                        .unwrap_or(48990);
                    let entry = by_id
                        .entry(device_id)
                        .or_insert_with(|| DiscoveredPeerRecord {
                            device_id,
                            display_name: info.get_fullname().to_owned(),
                            platform_os: info
                                .get_property_val_str("os")
                                .unwrap_or("unknown")
                                .to_owned(),
                            peer_port,
                            addresses: Vec::new(),
                        });
                    for ip in ips {
                        if !entry.addresses.contains(&ip) {
                            entry.addresses.push(ip);
                        }
                    }
                    entry.addresses.sort_by_key(|&ip| mdns_ip_sort_key(ip));
                }
            }
        }
        Ok(by_id.into_values().collect())
    }
}

#[async_trait]
impl DiscoveryProvider for MdnsDiscoveryProvider {
    fn provider_name(&self) -> &'static str {
        "lan-mdns"
    }

    async fn discover(&self) -> Result<Vec<DiscoveredRecord>, NetError> {
        let browser = SharedMdnsBrowser::get()?;
        browser.await_initial_warmup(self.browse_timeout).await;
        let mut records = Vec::new();
        for info in browser.snapshot_hosts() {
            let Some(host_id_str) = info.get_property_val_str("host_id") else {
                continue;
            };
            let Ok(host_id) = host_id_str.parse::<NodeId>() else {
                continue;
            };
            let platform_os = info
                .get_property_val_str("os")
                .unwrap_or("unknown")
                .to_owned();
            let udp_port: u16 = info
                .get_property_val_str("udp_port")
                .and_then(|v| v.parse().ok())
                .unwrap_or(DEFAULT_UDP_PORT);
            let wol_mac = info.get_property_val_str("wol_mac").and_then(parse_mac);

            let tcp_port = info.get_port();
            let mut usable_ips: Vec<IpAddr> = info
                .get_addresses()
                .iter()
                .copied()
                .filter(|&ip| is_usable_mdns_ip(ip))
                .collect();
            usable_ips.sort_by_key(|&ip| mdns_ip_sort_key(ip));
            usable_ips.dedup();
            if usable_ips.is_empty() {
                continue;
            }
            let endpoints: Vec<CandidateEndpoint> = usable_ips
                .into_iter()
                .map(|ip: IpAddr| CandidateEndpoint {
                    source: EndpointSource::LanMdns,
                    tcp_addr: SocketAddr::new(ip, tcp_port),
                    udp_addr: SocketAddr::new(ip, udp_port),
                    tailscale_derp_region: None,
                })
                .collect();

            records.push(DiscoveredRecord {
                host_id,
                display_name: info.get_fullname().to_owned(),
                platform_os,
                wol_mac,
                endpoints,
            });
        }
        Ok(records)
    }
}

pub fn format_mac(mac: [u8; 6]) -> String {
    format!(
        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
        mac[0], mac[1], mac[2], mac[3], mac[4], mac[5]
    )
}

pub fn parse_mac(s: &str) -> Option<[u8; 6]> {
    let parts: Vec<&str> = s.split([':', '-']).collect();
    if parts.len() != 6 {
        return None;
    }
    let mut mac = [0u8; 6];
    for (i, part) in parts.iter().enumerate() {
        mac[i] = u8::from_str_radix(part, 16).ok()?;
    }
    Some(mac)
}

/// Best-effort detection of the primary physical LAN NIC MAC address for Wake-on-LAN advertisement.
/// Excludes loopback, virtual bridges, WireGuard/Tailscale tunnels, Docker and container veths.
pub fn detect_primary_lan_mac() -> Option<[u8; 6]> {
    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = std::fs::read_dir("/sys/class/net") else {
            return None;
        };
        let mut candidates: Vec<(bool, String, [u8; 6])> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == "lo"
                || name.starts_with("tailscale")
                || name.starts_with("tun")
                || name.starts_with("tap")
                || name.starts_with("virbr")
                || name.starts_with("docker")
                || name.starts_with("br-")
                || name.starts_with("veth")
                || name.starts_with("waydroid")
                || name.starts_with("wg")
            {
                continue;
            }
            let path = entry.path();
            let Ok(addr_str) = std::fs::read_to_string(path.join("address")) else {
                continue;
            };
            let Some(mac) = parse_mac(addr_str.trim()) else {
                continue;
            };
            if mac == [0; 6] || (mac[0] & 0x01) != 0 {
                continue;
            }
            let is_up = std::fs::read_to_string(path.join("operstate"))
                .map(|s| s.trim() == "up")
                .unwrap_or(false);
            candidates.push((is_up, name, mac));
        }
        // Prefer currently-up wired Ethernet (`en*`/`eth*`) over Wi-Fi (`wl*`) over down links
        candidates.sort_by_key(|(is_up, name, _)| {
            let wired = name.starts_with("en") || name.starts_with("eth");
            (!*is_up, !wired, name.clone())
        });
        candidates.first().map(|(_, _, mac)| *mac)
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mdns_ip_filter_rejects_ipv6_link_local_and_prefers_private_ipv4() {
        let link_local_v6: IpAddr = "fe80::891e:d700:620a:c088".parse().unwrap();
        let loopback_v6: IpAddr = "::1".parse().unwrap();
        let loopback_v4: IpAddr = "127.0.0.1".parse().unwrap();
        let apipa_v4: IpAddr = "169.254.12.34".parse().unwrap();
        let tailscale_v4: IpAddr = "100.64.10.20".parse().unwrap();
        let lan_v4: IpAddr = "192.168.1.50".parse().unwrap();
        let ula_v6: IpAddr = "fd00::1".parse().unwrap();

        assert!(!is_usable_mdns_ip(link_local_v6));
        assert!(!is_usable_mdns_ip(loopback_v6));
        assert!(!is_usable_mdns_ip(loopback_v4));
        assert!(!is_usable_mdns_ip(apipa_v4));
        assert!(!is_usable_mdns_ip(tailscale_v4));
        assert!(is_usable_mdns_ip(lan_v4));
        assert!(is_usable_mdns_ip(ula_v6));

        assert!(is_unscoped_ipv6_link_local(SocketAddr::new(
            link_local_v6,
            48989
        )));
        assert!(!is_unscoped_ipv6_link_local(SocketAddr::new(lan_v4, 48989)));

        let mut ips = vec![
            ula_v6,
            "172.19.0.1".parse().unwrap(),
            "10.240.165.237".parse().unwrap(),
            lan_v4,
        ];
        ips.sort_by_key(|&ip| mdns_ip_sort_key(ip));
        assert_eq!(
            ips,
            vec![
                lan_v4,
                "10.240.165.237".parse().unwrap(),
                "172.19.0.1".parse().unwrap(),
                ula_v6,
            ]
        );
        assert!(is_virtual_or_tunnel_interface("virbr0"));
        assert!(is_virtual_or_tunnel_interface("ztdiyvnw5v"));
        assert!(is_virtual_or_tunnel_interface("tailscale0"));
        assert!(!is_virtual_or_tunnel_interface("enp4s0"));
    }
}
