use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use prismlink_media_common::ScenePreset;
use prismlink_net::{
    CandidateEndpoint, DEFAULT_TCP_PORT, DEFAULT_UDP_PORT, DiscoveredHost, DiscoveredRecord,
    DiscoveryAggregator, EndpointSource, MdnsDiscoveryProvider, TailscaleDiscoveryProvider,
    TailscaleLocalApi, format_mac, parse_mac, send_wol_magic_packet,
};
use prismlink_protocol::NodeId;
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;

use crate::ClientError;

/// Persistent record of a previously paired or manually added PrismLink Host (supports offline Wake-on-LAN).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownHostEntry {
    pub host_id: String,
    pub display_name: String,
    pub platform_os: String,
    pub last_lan_tcp: Option<SocketAddr>,
    pub last_lan_udp_port: u16,
    pub wol_mac: Option<String>,
    pub tailscale_host_name: Option<String>,
    pub tailscale_ip: Option<IpAddr>,
    pub preferred_preset: ScenePreset,
}

impl KnownHostEntry {
    pub fn parsed_node_id(&self) -> Option<NodeId> {
        self.host_id.parse().ok()
    }

    pub fn parsed_wol_mac(&self) -> Option<[u8; 6]> {
        self.wol_mac.as_deref().and_then(parse_mac)
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct KnownHostsFile {
    #[serde(default)]
    hosts: Vec<KnownHostEntry>,
}

/// Persistent host directory (`~/.config/prismlink/known_hosts.toml`) enabling offline WoL &
/// Tailscale-to-HostID merging.
#[derive(Debug, Default, Clone)]
pub struct KnownHostStore {
    entries: BTreeMap<NodeId, KnownHostEntry>,
}

impl KnownHostStore {
    pub fn default_path() -> PathBuf {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let home = std::env::var_os("HOME").unwrap_or_else(|| ".".into());
                PathBuf::from(home).join(".config")
            });
        base.join("prismlink").join("known_hosts.toml")
    }

    pub fn load(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let Ok(parsed) = toml::from_str::<KnownHostsFile>(&raw) else {
            return Self::default();
        };
        let mut entries = BTreeMap::new();
        for entry in parsed.hosts {
            if let Some(id) = entry.parsed_node_id() {
                entries.insert(id, entry);
            }
        }
        Self { entries }
    }

    pub fn save(&self, path: &Path) -> Result<(), ClientError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| ClientError::AuthRejected(e.to_string()))?;
        }
        let file = KnownHostsFile {
            hosts: self.entries.values().cloned().collect(),
        };
        let raw = toml::to_string_pretty(&file)
            .map_err(|e| ClientError::AuthRejected(format!("serialize known_hosts: {e}")))?;
        std::fs::write(path, raw).map_err(|e| ClientError::AuthRejected(e.to_string()))?;
        Ok(())
    }

    pub fn upsert_from_discovered(&mut self, host: &DiscoveredHost, preset: ScenePreset) {
        let lan_ep = host.endpoints.iter().find(|e| {
            e.source == EndpointSource::LanMdns || e.source == EndpointSource::StaticManual
        });
        let ts_ep = host
            .endpoints
            .iter()
            .find(|e| e.source == EndpointSource::Tailscale);

        let entry = self
            .entries
            .entry(host.host_id)
            .or_insert_with(|| KnownHostEntry {
                host_id: host.host_id.to_string(),
                display_name: host.display_name.clone(),
                platform_os: host.platform_os.clone(),
                last_lan_tcp: None,
                last_lan_udp_port: DEFAULT_UDP_PORT,
                wol_mac: None,
                tailscale_host_name: None,
                tailscale_ip: None,
                preferred_preset: preset,
            });

        if !host.display_name.is_empty() {
            entry.display_name = host.display_name.clone();
        }
        if !host.platform_os.is_empty() {
            entry.platform_os = host.platform_os.clone();
        }
        if let Some(mac) = host.wol_mac {
            entry.wol_mac = Some(format_mac(mac));
        }
        if let Some(ep) = lan_ep {
            entry.last_lan_tcp = Some(ep.tcp_addr);
            entry.last_lan_udp_port = ep.udp_addr.port();
        }
        if let Some(ep) = ts_ep {
            entry.tailscale_ip = Some(ep.tcp_addr.ip());
        }
        entry.preferred_preset = preset;
    }

    pub fn upsert_connected(
        &mut self,
        host_id: NodeId,
        host_name: &str,
        platform_os: &str,
        tcp_addr: SocketAddr,
        udp_port: u16,
        preset: ScenePreset,
    ) {
        let is_ts = prismlink_net::prober::is_tailscale_cgnat_ip(tcp_addr.ip());
        let entry = self
            .entries
            .entry(host_id)
            .or_insert_with(|| KnownHostEntry {
                host_id: host_id.to_string(),
                display_name: host_name.to_owned(),
                platform_os: platform_os.to_owned(),
                last_lan_tcp: None,
                last_lan_udp_port: udp_port,
                wol_mac: None,
                tailscale_host_name: None,
                tailscale_ip: None,
                preferred_preset: preset,
            });
        entry.display_name = host_name.to_owned();
        if !platform_os.is_empty() {
            entry.platform_os = platform_os.to_owned();
        }
        if is_ts {
            entry.tailscale_ip = Some(tcp_addr.ip());
        } else {
            entry.last_lan_tcp = Some(tcp_addr);
            entry.last_lan_udp_port = udp_port;
        }
        entry.preferred_preset = preset;
    }

    pub fn entries(&self) -> impl Iterator<Item = &KnownHostEntry> {
        self.entries.values()
    }

    pub fn get(&self, host_id: &NodeId) -> Option<&KnownHostEntry> {
        self.entries.get(host_id)
    }

    /// Update a saved/trusted host's display name, TCP address/port, UDP port, or WoL MAC.
    /// Returns `true` if the entry existed and was updated.
    pub fn update_host_endpoint(
        &mut self,
        host_id: NodeId,
        display_name: Option<String>,
        tcp_addr: Option<SocketAddr>,
        udp_port: Option<u16>,
        wol_mac: Option<Option<String>>,
    ) -> bool {
        let Some(entry) = self.entries.get_mut(&host_id) else {
            return false;
        };
        if let Some(name) = display_name {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                entry.display_name = trimmed.to_owned();
            }
        }
        if let Some(addr) = tcp_addr {
            if prismlink_net::prober::is_tailscale_cgnat_ip(addr.ip()) {
                entry.tailscale_ip = Some(addr.ip());
                entry.last_lan_tcp = Some(addr);
            } else {
                entry.last_lan_tcp = Some(addr);
            }
        }
        if let Some(port) = udp_port
            && port > 0
        {
            entry.last_lan_udp_port = port;
        }
        if let Some(mac_opt) = wol_mac {
            entry.wol_mac = mac_opt.and_then(|s| {
                let t = s.trim();
                if t.is_empty() {
                    None
                } else {
                    Some(t.to_owned())
                }
            });
        }
        true
    }

    /// Remove (forget) a saved host from `known_hosts.toml`.
    pub fn remove_host(&mut self, host_id: &NodeId) -> bool {
        self.entries.remove(host_id).is_some()
    }
}

/// Unified host card model combining live mDNS, live Tailscale LocalAPI, and TCP-probed Known Hosts.
#[derive(Debug, Clone, PartialEq)]
pub struct UnifiedHostCard {
    pub host_id: NodeId,
    pub display_name: String,
    pub platform_os: String,
    pub online: bool,
    pub rtt_ms: Option<f32>,
    pub wol_mac: Option<[u8; 6]>,
    pub endpoints: Vec<CandidateEndpoint>,
    pub has_lan: bool,
    pub has_tailscale_p2p: bool,
    pub derp_region: Option<String>,
    pub preferred_preset: ScenePreset,
}

async fn probe_tcp_rtt(addr: SocketAddr, timeout: Duration) -> Option<f32> {
    let start = Instant::now();
    match tokio::time::timeout(timeout, TcpStream::connect(addr)).await {
        Ok(Ok(stream)) => {
            let rtt_ms = start.elapsed().as_secs_f32() * 1000.0;
            drop(stream);
            Some(rtt_ms)
        }
        _ => None,
    }
}

async fn probe_known_hosts_concurrently(
    known: &KnownHostStore,
    timeout: Duration,
) -> BTreeMap<NodeId, (SocketAddr, f32)> {
    let mut join_set = tokio::task::JoinSet::new();
    for (id, entry) in &known.entries {
        let host_id = *id;
        let mut targets = Vec::new();
        if let Some(lan_tcp) = entry.last_lan_tcp {
            targets.push(lan_tcp);
        }
        if let Some(ts_ip) = entry.tailscale_ip {
            let port = entry
                .last_lan_tcp
                .map(|a| a.port())
                .unwrap_or(DEFAULT_TCP_PORT);
            let ts_addr = SocketAddr::new(ts_ip, port);
            if !targets.contains(&ts_addr) {
                targets.push(ts_addr);
            }
        }
        if targets.is_empty() {
            continue;
        }
        join_set.spawn(async move {
            for addr in targets {
                if let Some(rtt_ms) = probe_tcp_rtt(addr, timeout).await {
                    return Some((host_id, addr, rtt_ms));
                }
            }
            None
        });
    }

    let mut reachable = BTreeMap::new();
    while let Some(res) = join_set.join_next().await {
        if let Ok(Some((id, addr, rtt_ms))) = res {
            reachable.insert(id, (addr, rtt_ms));
        }
    }
    reachable
}

/// Run mDNS + Tailscale LocalAPI discovery concurrently with fast TCP reachability probes on
/// all saved `KnownHostStore` endpoints so hosts behind bridges/VLANs (where mDNS multicast is
/// blocked) still show as live online cards with real RTT.
pub async fn discover_unified_hosts(
    known: &KnownHostStore,
    mdns_timeout: Duration,
) -> Vec<UnifiedHostCard> {
    let mut agg = DiscoveryAggregator::new();
    agg.add_provider(Arc::new(MdnsDiscoveryProvider::new(mdns_timeout)));

    // Map known paired hosts into TailscaleDiscoveryProvider so Tailscale peers merge by HostID
    let mut ts_provider = TailscaleDiscoveryProvider::new(TailscaleLocalApi::default());
    for entry in known.entries() {
        if let Some(id) = entry.parsed_node_id() {
            ts_provider = ts_provider.with_known_peer(entry.display_name.clone(), id);
            if let Some(ts_name) = &entry.tailscale_host_name {
                ts_provider = ts_provider.with_known_peer(ts_name.clone(), id);
            }
        }
    }
    agg.add_provider(Arc::new(ts_provider));

    // Run mDNS/Tailscale discovery and TCP reachability probes for saved hosts in parallel
    let tcp_probe_timeout =
        mdns_timeout.clamp(Duration::from_millis(250), Duration::from_millis(500));
    let (discovered_hosts, known_tcp_probes) = tokio::join!(
        agg.discover_all(),
        probe_known_hosts_concurrently(known, tcp_probe_timeout)
    );

    // Also probe raw Tailscale peers that aren't paired yet (synthesized deterministic lookup card)
    let mut live_by_id: BTreeMap<NodeId, DiscoveredHost> = BTreeMap::new();
    for host in discovered_hosts {
        live_by_id.insert(host.host_id, host);
    }

    // Merge raw unpaired online Tailscale peers via LocalAPI so users see all online Tailscale machines
    if let Ok(ts_status) = TailscaleLocalApi::default().status().await {
        for peer in ts_status.peers {
            if !peer.online || peer.tailscale_ips.is_empty() {
                continue;
            }
            let already_present = live_by_id.values().any(|h| {
                h.endpoints
                    .iter()
                    .any(|e| peer.tailscale_ips.contains(&e.tcp_addr.ip()))
            });
            if already_present {
                continue;
            }
            let synth_id =
                NodeId::from_ed25519_pubkey(blake3::hash(peer.dns_name.as_bytes()).as_bytes());
            let derp = peer.active_derp_region();
            let endpoints = peer
                .tailscale_ips
                .into_iter()
                .map(|ip| CandidateEndpoint {
                    source: EndpointSource::Tailscale,
                    tcp_addr: SocketAddr::new(ip, DEFAULT_TCP_PORT),
                    udp_addr: SocketAddr::new(ip, DEFAULT_UDP_PORT),
                    tailscale_derp_region: derp.clone(),
                })
                .collect();
            DiscoveryAggregator::merge_records(
                &mut live_by_id,
                vec![DiscoveredRecord {
                    host_id: synth_id,
                    display_name: peer.host_name,
                    platform_os: "tailscale".into(),
                    wol_mac: None,
                    endpoints,
                }],
            );
        }
    }

    let mut cards: BTreeMap<NodeId, UnifiedHostCard> = BTreeMap::new();
    for (id, h) in live_by_id {
        let known_entry = known.entries.get(&id);
        let wol_mac = h
            .wol_mac
            .or_else(|| known_entry.and_then(KnownHostEntry::parsed_wol_mac));
        let has_lan = h.endpoints.iter().any(|e| {
            e.source == EndpointSource::LanMdns || e.source == EndpointSource::StaticManual
        });
        let has_tailscale_p2p = h
            .endpoints
            .iter()
            .any(|e| e.source == EndpointSource::Tailscale && e.tailscale_derp_region.is_none());
        let derp_region = h
            .endpoints
            .iter()
            .find_map(|e| e.tailscale_derp_region.clone());
        let probed_rtt = known_tcp_probes.get(&id).map(|(_, rtt)| *rtt);

        cards.insert(
            id,
            UnifiedHostCard {
                host_id: id,
                display_name: h.display_name,
                platform_os: h.platform_os,
                online: true,
                rtt_ms: probed_rtt,
                wol_mac,
                endpoints: h.endpoints,
                has_lan,
                has_tailscale_p2p,
                derp_region,
                preferred_preset: known_entry
                    .map(|e| e.preferred_preset)
                    .unwrap_or(ScenePreset::FpsEsports),
            },
        );
    }

    // Append saved known hosts (online via direct TCP probe when mDNS multicast is unavailable,
    // or offline with saved MAC for one-click Wake-on-LAN)
    for (id, entry) in &known.entries {
        if cards.contains_key(id) {
            continue;
        }
        let saved_udp = if entry.last_lan_udp_port > 0 {
            entry.last_lan_udp_port
        } else {
            DEFAULT_UDP_PORT
        };
        let saved_tcp_port = entry
            .last_lan_tcp
            .map(|a| a.port())
            .unwrap_or(DEFAULT_TCP_PORT);

        let mut endpoints = Vec::new();
        if let Some(tcp_addr) = entry.last_lan_tcp {
            let source = if prismlink_net::prober::is_tailscale_cgnat_ip(tcp_addr.ip()) {
                EndpointSource::Tailscale
            } else {
                EndpointSource::StaticManual
            };
            endpoints.push(CandidateEndpoint {
                source,
                tcp_addr,
                udp_addr: SocketAddr::new(tcp_addr.ip(), saved_udp),
                tailscale_derp_region: None,
            });
        }
        if let Some(ts_ip) = entry.tailscale_ip {
            let ts_tcp = SocketAddr::new(ts_ip, saved_tcp_port);
            if !endpoints.iter().any(|e| e.tcp_addr == ts_tcp) {
                endpoints.push(CandidateEndpoint {
                    source: EndpointSource::Tailscale,
                    tcp_addr: ts_tcp,
                    udp_addr: SocketAddr::new(ts_ip, saved_udp),
                    tailscale_derp_region: None,
                });
            }
        }

        let probe_hit = known_tcp_probes.get(id).copied();
        let online = probe_hit.is_some();
        let rtt_ms = probe_hit.map(|(_, rtt)| rtt);
        if let Some((hit_addr, _)) = probe_hit
            && let Some(idx) = endpoints.iter().position(|e| e.tcp_addr == hit_addr)
            && idx > 0
        {
            endpoints.swap(0, idx);
        }
        let has_lan = endpoints.iter().any(|e| {
            e.source == EndpointSource::LanMdns || e.source == EndpointSource::StaticManual
        });
        let has_tailscale_p2p = online
            && !has_lan
            && endpoints
                .iter()
                .any(|e| e.source == EndpointSource::Tailscale);

        cards.insert(
            *id,
            UnifiedHostCard {
                host_id: *id,
                display_name: entry.display_name.clone(),
                platform_os: entry.platform_os.clone(),
                online,
                rtt_ms,
                wol_mac: entry.parsed_wol_mac(),
                endpoints,
                has_lan,
                has_tailscale_p2p,
                derp_region: None,
                preferred_preset: entry.preferred_preset,
            },
        );
    }

    let mut out: Vec<UnifiedHostCard> = cards.into_values().collect();
    out.sort_by(|a, b| {
        b.online
            .cmp(&a.online)
            .then(b.has_lan.cmp(&a.has_lan))
            .then(a.display_name.cmp(&b.display_name))
    });
    out
}

/// Broadcast a Layer-2 Wake-on-LAN magic packet for an offline Host MAC.
pub async fn wake_host_wol(mac: [u8; 6]) -> Result<(), ClientError> {
    send_wol_magic_packet(mac, "255.255.255.255:9".parse().unwrap()).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use prismlink_protocol::IdentityKeypair;

    #[tokio::test]
    async fn discover_unified_hosts_probes_saved_known_host_tcp_without_mdns() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let live_addr = listener.local_addr().unwrap();
        let _accept_task = tokio::spawn(async move {
            let _ = listener.accept().await;
        });

        let host_id = IdentityKeypair::generate().node_id();
        let mut store = KnownHostStore::default();
        store.upsert_connected(
            host_id,
            "VM-No-Mdns",
            "linux",
            live_addr,
            49102,
            ScenePreset::FpsEsports,
        );

        let cards = discover_unified_hosts(&store, Duration::from_millis(80)).await;
        let card = cards
            .iter()
            .find(|c| c.host_id == host_id)
            .expect("saved host must appear");
        assert!(card.online, "saved host with open TCP port must be online");
        assert!(card.rtt_ms.is_some(), "TCP probe should populate rtt_ms");
        assert_eq!(card.endpoints[0].tcp_addr, live_addr);
        assert_eq!(card.endpoints[0].udp_addr.port(), 49102);

        // Update endpoint & verify persistence + removal
        let new_addr: SocketAddr = "192.168.1.100:49101".parse().unwrap();
        assert!(store.update_host_endpoint(
            host_id,
            Some("Host-Renamed".into()),
            Some(new_addr),
            Some(49102),
            Some(Some("02:00:00:00:00:01".into())),
        ));
        let tmp = std::env::temp_dir().join(format!(
            "prismlink-known-hosts-test-{}.toml",
            std::process::id()
        ));
        store.save(&tmp).unwrap();
        let reloaded = KnownHostStore::load(&tmp);
        let entry = reloaded.get(&host_id).unwrap();
        assert_eq!(entry.display_name, "Host-Renamed");
        assert_eq!(entry.last_lan_tcp, Some(new_addr));
        assert_eq!(entry.last_lan_udp_port, 49102);
        assert_eq!(entry.wol_mac.as_deref(), Some("02:00:00:00:00:01"));

        let mut mut_store = reloaded;
        assert!(mut_store.remove_host(&host_id));
        mut_store.save(&tmp).unwrap();
        assert!(KnownHostStore::load(&tmp).get(&host_id).is_none());
        let _ = std::fs::remove_file(&tmp);
    }
}
