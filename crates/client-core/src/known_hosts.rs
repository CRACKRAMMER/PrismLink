use std::collections::{BTreeMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use prismlink_media_common::ScenePreset;
use prismlink_net::{
    CandidateEndpoint, DEFAULT_TCP_PORT, DEFAULT_UDP_PORT, DiscoveredHost, DiscoveredRecord,
    DiscoveryAggregator, EndpointSource, MdnsDiscoveryProvider, RelayDiscoveryProvider,
    TailscaleDiscoveryProvider, TailscaleLocalApi, TailscalePeer, ZeroTierDiscoveryProvider,
    format_mac, parse_mac, probe_tcp_tls_host_id, probe_udp_host_info, send_wol_magic_packet,
};
use prismlink_protocol::{NodeId, ProbeHostInfo};
use serde::{Deserialize, Serialize};

use crate::ClientError;

const MAX_SAVED_ENDPOINTS_PER_HOST: usize = 16;

/// Persisted multi-IP endpoint entry for a Host (LAN, Tailscale, ZeroTier, or manual static IP).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedHostEndpoint {
    pub ip: IpAddr,
    #[serde(default = "default_saved_tcp_port")]
    pub tcp_port: u16,
    #[serde(default = "default_saved_udp_port")]
    pub udp_port: u16,
    /// `"lan"` | `"tailscale"` | `"zerotier"` | `"manual"`
    #[serde(default = "default_saved_source")]
    pub source: String,
    #[serde(default)]
    pub last_seen_unix: u64,
}

fn default_saved_tcp_port() -> u16 {
    DEFAULT_TCP_PORT
}

fn default_saved_udp_port() -> u16 {
    DEFAULT_UDP_PORT
}

fn default_saved_source() -> String {
    "manual".to_owned()
}

pub(crate) fn endpoint_source_tag(source: EndpointSource) -> &'static str {
    match source {
        EndpointSource::LanMdns => "lan",
        EndpointSource::Tailscale => "tailscale",
        EndpointSource::ZeroTier => "zerotier",
        EndpointSource::RelayP2p | EndpointSource::RelayTunnel => "relay",
        EndpointSource::StaticManual => "manual",
    }
}

pub(crate) fn endpoint_source_from_tag(tag: &str, ip: IpAddr) -> EndpointSource {
    match tag.trim().to_ascii_lowercase().as_str() {
        "lan" => EndpointSource::LanMdns,
        "tailscale" => EndpointSource::Tailscale,
        "zerotier" => EndpointSource::ZeroTier,
        _ => {
            if prismlink_net::prober::is_tailscale_cgnat_ip(ip) {
                EndpointSource::Tailscale
            } else {
                EndpointSource::StaticManual
            }
        }
    }
}

/// Persistent record of a previously paired or manually added PrismLink Host (supports offline Wake-on-LAN,
/// multi-IP endpoint persistence across LAN/Tailscale/ZeroTier, optional manual IP pinning,
/// and Address Book Pro metadata: custom alias, tags, favorites, notes, recents & cached app catalog).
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
    /// User-defined alias (never overwritten by automatic mDNS/Tailscale discovery!).
    #[serde(default)]
    pub custom_alias: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub last_connected_unix: u64,
    #[serde(default)]
    pub connect_count: u32,
    /// Cached `(app_id, app_name)` catalog advertised by this Host during `NegotiatedSession`.
    #[serde(default)]
    pub cached_apps: Vec<(String, String)>,
    /// All known IP endpoints for this Host (LAN, secondary NICs, Tailscale, ZeroTier, manual).
    #[serde(default)]
    pub known_endpoints: Vec<SavedHostEndpoint>,
    /// Optional manually pinned preferred IP selected in the Host Configuration Drawer.
    /// `None` means automatic Happy Eyeballs best-path selection (LAN > P2P > Relay).
    #[serde(default)]
    pub preferred_ip: Option<IpAddr>,
}

impl KnownHostEntry {
    pub fn parsed_node_id(&self) -> Option<NodeId> {
        self.host_id.parse().ok()
    }

    pub fn parsed_wol_mac(&self) -> Option<[u8; 6]> {
        self.wol_mac.as_deref().and_then(parse_mac)
    }

    /// Preferred display label: user `custom_alias` takes precedence over advertised `display_name`.
    pub fn effective_name(&self) -> &str {
        self.custom_alias
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.display_name)
    }

    /// Record or refresh a multi-IP endpoint on this host (deduplicated by IP, capped at 16 entries).
    pub fn record_endpoint(&mut self, tcp_addr: SocketAddr, udp_port: u16, source: EndpointSource) {
        let ip = tcp_addr.ip();
        if ip.is_unspecified() {
            return;
        }
        let now = unix_now_secs();
        let udp = if udp_port > 0 {
            udp_port
        } else {
            DEFAULT_UDP_PORT
        };
        let src_tag = endpoint_source_tag(source).to_owned();
        if let Some(existing) = self.known_endpoints.iter_mut().find(|e| e.ip == ip) {
            existing.tcp_port = tcp_addr.port();
            existing.udp_port = udp;
            if existing.source == "manual" || source != EndpointSource::StaticManual {
                existing.source = src_tag;
            }
            existing.last_seen_unix = now;
        } else {
            self.known_endpoints.push(SavedHostEndpoint {
                ip,
                tcp_port: tcp_addr.port(),
                udp_port: udp,
                source: src_tag,
                last_seen_unix: now,
            });
            if self.known_endpoints.len() > MAX_SAVED_ENDPOINTS_PER_HOST {
                self.known_endpoints
                    .sort_by_key(|a| std::cmp::Reverse(a.last_seen_unix));
                self.known_endpoints.truncate(MAX_SAVED_ENDPOINTS_PER_HOST);
            }
        }
    }

    /// Materialize all persisted candidate endpoints (migrating legacy `last_lan_tcp` & `tailscale_ip`
    /// seamlessly alongside `known_endpoints`).
    pub fn all_candidate_endpoints(&self) -> Vec<CandidateEndpoint> {
        let saved_udp = if self.last_lan_udp_port > 0 {
            self.last_lan_udp_port
        } else {
            DEFAULT_UDP_PORT
        };
        let saved_tcp_port = self
            .last_lan_tcp
            .map(|a| a.port())
            .unwrap_or(DEFAULT_TCP_PORT);

        let mut out: Vec<CandidateEndpoint> = Vec::new();
        for ep in &self.known_endpoints {
            let tcp_addr = SocketAddr::new(ep.ip, ep.tcp_port);
            let udp_addr = SocketAddr::new(ep.ip, ep.udp_port);
            if !out.iter().any(|x| x.tcp_addr.ip() == ep.ip) {
                out.push(CandidateEndpoint {
                    source: endpoint_source_from_tag(&ep.source, ep.ip),
                    tcp_addr,
                    udp_addr,
                    tailscale_derp_region: None,
                });
            }
        }
        if let Some(tcp_addr) = self.last_lan_tcp
            && !out.iter().any(|x| x.tcp_addr.ip() == tcp_addr.ip())
        {
            let source = if prismlink_net::prober::is_tailscale_cgnat_ip(tcp_addr.ip()) {
                EndpointSource::Tailscale
            } else {
                EndpointSource::StaticManual
            };
            out.push(CandidateEndpoint {
                source,
                tcp_addr,
                udp_addr: SocketAddr::new(tcp_addr.ip(), saved_udp),
                tailscale_derp_region: None,
            });
        }
        if let Some(ts_ip) = self.tailscale_ip
            && !out.iter().any(|x| x.tcp_addr.ip() == ts_ip)
        {
            out.push(CandidateEndpoint {
                source: EndpointSource::Tailscale,
                tcp_addr: SocketAddr::new(ts_ip, saved_tcp_port),
                udp_addr: SocketAddr::new(ts_ip, saved_udp),
                tailscale_derp_region: None,
            });
        }
        out
    }
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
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
        crate::default_client_config_dir().join("known_hosts.toml")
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
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let file = KnownHostsFile {
            hosts: self.entries.values().cloned().collect(),
        };
        let raw = toml::to_string_pretty(&file)
            .map_err(|e| ClientError::AuthRejected(format!("serialize known_hosts: {e}")))?;
        // Atomic write with strict 0600 permissions on Unix (L-5).
        let unique = format!(
            ".{}.tmp.{}.{}",
            path.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("known_hosts.toml"),
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        let tmp_path = path.with_file_name(unique);
        {
            use std::io::Write;
            let mut opts = std::fs::OpenOptions::new();
            opts.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                opts.mode(0o600);
            }
            let mut f = opts
                .open(&tmp_path)
                .map_err(|e| ClientError::AuthRejected(format!("create temp known_hosts: {e}")))?;
            if let Err(e) = f.write_all(raw.as_bytes()).and_then(|_| f.sync_all()) {
                let _ = std::fs::remove_file(&tmp_path);
                return Err(ClientError::AuthRejected(e.to_string()));
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));
        }
        if let Err(e) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(ClientError::AuthRejected(e.to_string()));
        }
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
                custom_alias: None,
                tags: Vec::new(),
                favorite: false,
                notes: String::new(),
                last_connected_unix: 0,
                connect_count: 0,
                cached_apps: Vec::new(),
                known_endpoints: Vec::new(),
                preferred_ip: None,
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
        for ep in &host.endpoints {
            entry.record_endpoint(ep.tcp_addr, ep.udp_addr.port(), ep.source);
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
                custom_alias: None,
                tags: Vec::new(),
                favorite: false,
                notes: String::new(),
                last_connected_unix: 0,
                connect_count: 0,
                cached_apps: Vec::new(),
                known_endpoints: Vec::new(),
                preferred_ip: None,
            });
        entry.display_name = host_name.to_owned();
        if !platform_os.is_empty() {
            entry.platform_os = platform_os.to_owned();
        }
        if is_ts {
            entry.tailscale_ip = Some(tcp_addr.ip());
            entry.record_endpoint(tcp_addr, udp_port, EndpointSource::Tailscale);
        } else {
            entry.last_lan_tcp = Some(tcp_addr);
            entry.last_lan_udp_port = udp_port;
            entry.record_endpoint(tcp_addr, udp_port, EndpointSource::StaticManual);
        }
        entry.preferred_preset = preset;
        entry.last_connected_unix = unix_now_secs();
        entry.connect_count = entry.connect_count.saturating_add(1);
    }

    /// Record additional discovered endpoints for an already-saved host (e.g. ZeroTier, secondary NIC, Tailscale).
    pub fn record_host_endpoints(&mut self, host_id: NodeId, endpoints: &[CandidateEndpoint]) {
        if let Some(entry) = self.entries.get_mut(&host_id) {
            for ep in endpoints {
                entry.record_endpoint(ep.tcp_addr, ep.udp_addr.port(), ep.source);
                if ep.source == EndpointSource::Tailscale && entry.tailscale_ip.is_none() {
                    entry.tailscale_ip = Some(ep.tcp_addr.ip());
                }
            }
        }
    }

    /// Pin or clear the user's preferred IP address for a saved host (`None` = auto Happy Eyeballs).
    pub fn set_preferred_ip(&mut self, host_id: NodeId, preferred_ip: Option<IpAddr>) -> bool {
        let Some(entry) = self.entries.get_mut(&host_id) else {
            return false;
        };
        entry.preferred_ip = preferred_ip;
        true
    }

    /// Record a completed handshake's advertised Host App Catalog without clobbering `custom_alias`.
    pub fn update_cached_apps(&mut self, host_id: NodeId, apps: Vec<(String, String)>) {
        if let Some(entry) = self.entries.get_mut(&host_id) {
            entry.cached_apps = apps;
            entry.last_connected_unix = unix_now_secs();
        }
    }

    /// Update Address Book Pro user metadata (`custom_alias`, `tags`, `favorite`, `notes`).
    pub fn update_metadata(
        &mut self,
        host_id: NodeId,
        custom_alias: Option<Option<String>>,
        tags: Option<Vec<String>>,
        favorite: Option<bool>,
        notes: Option<String>,
    ) -> bool {
        let Some(entry) = self.entries.get_mut(&host_id) else {
            return false;
        };
        if let Some(alias_opt) = custom_alias {
            entry.custom_alias = alias_opt.and_then(|s| {
                let t = s.trim();
                if t.is_empty() {
                    None
                } else {
                    Some(t.to_owned())
                }
            });
        }
        if let Some(raw_tags) = tags {
            let mut clean = Vec::new();
            for t in raw_tags {
                let trimmed = t.trim();
                if !trimmed.is_empty()
                    && !clean
                        .iter()
                        .any(|x: &String| x.eq_ignore_ascii_case(trimmed))
                {
                    clean.push(trimmed.chars().take(32).collect());
                }
                if clean.len() >= 12 {
                    break;
                }
            }
            entry.tags = clean;
        }
        if let Some(fav) = favorite {
            entry.favorite = fav;
        }
        if let Some(note) = notes {
            entry.notes = note.chars().take(512).collect();
        }
        true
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
            let eff_udp = udp_port
                .filter(|&p| p > 0)
                .unwrap_or(entry.last_lan_udp_port);
            if prismlink_net::prober::is_tailscale_cgnat_ip(addr.ip()) {
                entry.tailscale_ip = Some(addr.ip());
                entry.last_lan_tcp = Some(addr);
                entry.record_endpoint(addr, eff_udp, EndpointSource::Tailscale);
            } else {
                entry.last_lan_tcp = Some(addr);
                entry.record_endpoint(addr, eff_udp, EndpointSource::StaticManual);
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

/// Unified host card model combining live mDNS, Tailscale, ZeroTier, and concurrently-probed Known Hosts.
#[derive(Debug, Clone, PartialEq)]
pub struct UnifiedHostCard {
    pub host_id: NodeId,
    pub display_name: String,
    pub custom_alias: Option<String>,
    pub tags: Vec<String>,
    pub favorite: bool,
    pub notes: String,
    pub last_connected_unix: u64,
    pub connect_count: u32,
    pub apps: Vec<(String, String)>,
    pub platform_os: String,
    pub online: bool,
    /// True when direct UDP probes failed (e.g. firewall blocking UDP 48990) yet TLS 1.3 TCP
    /// authenticated the exact HostID, so UI can display "UDP Restricted / TCP Only" instead of "Offline".
    pub udp_restricted: bool,
    pub rtt_ms: Option<f32>,
    pub wol_mac: Option<[u8; 6]>,
    pub endpoints: Vec<CandidateEndpoint>,
    /// Measured RTT (in ms) per reachable endpoint IP (for Host drawer display & smart ordering).
    pub endpoint_rtts: BTreeMap<IpAddr, f32>,
    /// Optional manually pinned preferred IP from `KnownHostEntry::preferred_ip`.
    pub preferred_ip: Option<IpAddr>,
    pub has_lan: bool,
    pub has_tailscale_p2p: bool,
    pub has_zerotier: bool,
    pub derp_region: Option<String>,
    pub preferred_preset: ScenePreset,
    /// True ONLY for unpaired Tailscale peers whose temporary `NodeId` was synthesized from DNS name
    /// (never inferred from display string `platform_os == "tailscale"`, preventing mDNS pinning downgrade `H-7`).
    pub host_id_synthetic: bool,
}

/// Concurrently probe ALL saved endpoints of ALL known hosts in parallel using authenticated
/// application-layer UDP `ProbePong` probes (immune to Clash/Mihomo/Surge TUN synthetic TCP ACKs!).
///
/// When a peer replies with `ProbeHostInfo`, its Ed25519 `host_id` MUST match `expected_host_id`
/// so DHCP IP reuse by a different machine never falsely shows a powered-off host as online.
async fn probe_known_hosts_concurrently(
    known: &KnownHostStore,
    timeout: Duration,
) -> BTreeMap<NodeId, BTreeMap<IpAddr, (SocketAddr, f32)>> {
    let mut join_set = tokio::task::JoinSet::new();
    for (id, entry) in &known.entries {
        let host_id = *id;
        for ep in entry.all_candidate_endpoints() {
            let tcp_addr = ep.tcp_addr;
            let udp_addr = ep.udp_addr;
            join_set.spawn(async move {
                let udp_budget = timeout.max(Duration::from_millis(180));
                if let Some((info_opt, u)) = probe_udp_host_info(udp_addr, udp_budget).await {
                    if let Some(info) = info_opt
                        && info.host_id != host_id
                    {
                        // DHCP IP was reassigned to a different PrismLink host; reject stale card hit.
                        return None;
                    }
                    return Some((host_id, tcp_addr, u));
                }
                None
            });
        }
    }

    let mut reachable: BTreeMap<NodeId, BTreeMap<IpAddr, (SocketAddr, f32)>> = BTreeMap::new();
    while let Some(res) = join_set.join_next().await {
        if let Ok(Some((id, addr, rtt_ms))) = res {
            reachable
                .entry(id)
                .or_default()
                .insert(addr.ip(), (addr, rtt_ms));
        }
    }
    reachable
}

/// Normalize a host/DNS/mDNS label (stripping `._prismlink._tcp.local.` and `.local.` suffixes)
/// for reliable cross-provider matching between mDNS and Tailscale peers.
fn normalize_host_label(name: &str) -> String {
    name.trim()
        .trim_end_matches('.')
        .split('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Probe unpaired Tailscale peers concurrently via UDP discovery (`ProbeHostInfo`) ONLY
/// so mobile/client devices, stopped daemons, or TUN-proxied dead IPs are NEVER falsely shown online,
/// AND newer Hosts return their true Ed25519 `HostID` to merge seamlessly with LAN mDNS / ZeroTier!
async fn probe_unpaired_tailscale_peers(
    peers: Vec<TailscalePeer>,
    existing_ips: &HashSet<IpAddr>,
    tcp_port: u16,
    udp_port: u16,
    timeout: Duration,
) -> Vec<(TailscalePeer, SocketAddr, f32, Option<ProbeHostInfo>)> {
    let mut join_set = tokio::task::JoinSet::new();
    for peer in peers {
        if !peer.online
            || peer.tailscale_ips.is_empty()
            || !peer.supports_host_daemon()
            || peer
                .tailscale_ips
                .iter()
                .any(|ip| existing_ips.contains(ip))
        {
            continue;
        }
        let mut ips = peer.tailscale_ips.clone();
        ips.sort_by_key(|ip| !ip.is_ipv4());
        join_set.spawn(async move {
            let mut per_ip = tokio::task::JoinSet::new();
            for ip in ips {
                per_ip.spawn(async move {
                    let udp_addr = SocketAddr::new(ip, udp_port);
                    let udp_budget = timeout.max(Duration::from_millis(180));
                    let (info, u) = probe_udp_host_info(udp_addr, udp_budget).await?;
                    let port = info
                        .as_ref()
                        .map(|i| i.tcp_port)
                        .filter(|&p| p > 0)
                        .unwrap_or(tcp_port);
                    Some((SocketAddr::new(ip, port), u, info))
                });
            }
            let mut best: Option<(SocketAddr, f32, Option<ProbeHostInfo>)> = None;
            while let Some(joined) = per_ip.join_next().await {
                if let Ok(Some(cand)) = joined {
                    let replace = match &best {
                        None => true,
                        Some((_, cur_rtt, cur_info)) => {
                            (cand.2.is_some() && cur_info.is_none()) || cand.1 < *cur_rtt
                        }
                    };
                    if replace {
                        best = Some(cand);
                    }
                }
            }
            best.map(|(addr, rtt, info)| (peer, addr, rtt, info))
        });
    }

    let mut reachable = Vec::new();
    while let Some(res) = join_set.join_next().await {
        if let Ok(Some(hit)) = res {
            reachable.push(hit);
        }
    }
    reachable
}

fn endpoint_link_tier(ep: &CandidateEndpoint) -> u8 {
    match ep.source {
        EndpointSource::LanMdns | EndpointSource::StaticManual => {
            if prismlink_net::prober::is_tailscale_cgnat_ip(ep.tcp_addr.ip()) {
                if ep.tailscale_derp_region.is_some() {
                    3
                } else {
                    1
                }
            } else {
                0
            }
        }
        EndpointSource::Tailscale => {
            if ep.tailscale_derp_region.is_some() {
                3
            } else {
                1
            }
        }
        EndpointSource::ZeroTier => 1,
        EndpointSource::RelayP2p => 2,
        EndpointSource::RelayTunnel => 3,
    }
}

/// Deterministically order a host's candidate endpoints:
/// 1. User-pinned `preferred_ip` (if present) always comes first.
/// 2. Reachable endpoints beat unreachable ones.
/// 3. Physical LAN (tier 0) beats Tailscale/ZeroTier P2P (tier 1) beats Relay/DERP (tier 2–3).
/// 4. Lowest measured RTT wins within the same tier.
pub fn sort_host_endpoints(
    endpoints: &mut [CandidateEndpoint],
    endpoint_rtts: &BTreeMap<IpAddr, f32>,
    preferred_ip: Option<IpAddr>,
) {
    endpoints.sort_by(|a, b| {
        let a_pin = preferred_ip == Some(a.tcp_addr.ip());
        let b_pin = preferred_ip == Some(b.tcp_addr.ip());
        let a_rtt = endpoint_rtts.get(&a.tcp_addr.ip()).copied();
        let b_rtt = endpoint_rtts.get(&b.tcp_addr.ip()).copied();
        b_pin
            .cmp(&a_pin)
            .then(b_rtt.is_some().cmp(&a_rtt.is_some()))
            .then(endpoint_link_tier(a).cmp(&endpoint_link_tier(b)))
            .then(
                a_rtt
                    .unwrap_or(f32::MAX)
                    .total_cmp(&b_rtt.unwrap_or(f32::MAX)),
            )
            .then(
                prismlink_net::mdns_ip_sort_key(a.tcp_addr.ip())
                    .cmp(&prismlink_net::mdns_ip_sort_key(b.tcp_addr.ip())),
            )
    });
}

/// Run mDNS + Tailscale + ZeroTier discovery concurrently with parallel reachability probes on
/// all saved `KnownHostStore` endpoints so hosts behind bridges/VLANs/overlays show as single
/// deduplicated cards with per-IP RTT.
pub async fn discover_unified_hosts(
    known: &KnownHostStore,
    mdns_timeout: Duration,
) -> Vec<UnifiedHostCard> {
    discover_unified_hosts_with_options(known, mdns_timeout, true).await
}

/// Variant of [`discover_unified_hosts`] that lets callers honor `ClientUiSettings::auto_discover_lan`
/// by optionally skipping LAN mDNS probing while keeping Tailscale, ZeroTier, and saved-host probes active.
pub async fn discover_unified_hosts_with_options(
    known: &KnownHostStore,
    mdns_timeout: Duration,
    enable_mdns: bool,
) -> Vec<UnifiedHostCard> {
    discover_unified_hosts_with_relay(known, mdns_timeout, enable_mdns, None, None).await
}

/// Full discovery variant additionally querying a configured `prismlink-relay` for known `HostID`s
/// and running an authenticated TLS 1.3 TCP fallback probe when UDP probes fail (distinguishing
/// firewall-blocked UDP hosts from genuinely offline machines while remaining immune to TUN SYN-ACKs).
pub async fn discover_unified_hosts_with_relay(
    known: &KnownHostStore,
    mdns_timeout: Duration,
    enable_mdns: bool,
    relay_server: Option<&str>,
    relay_key: Option<&str>,
) -> Vec<UnifiedHostCard> {
    let mut agg = DiscoveryAggregator::new();
    if enable_mdns {
        agg.add_provider(Arc::new(MdnsDiscoveryProvider::new(mdns_timeout)));
    }
    agg.add_provider(Arc::new(ZeroTierDiscoveryProvider::new(mdns_timeout)));
    if let Some(relay_addr) = relay_server.map(str::trim).filter(|s| !s.is_empty()) {
        let known_ids: Vec<NodeId> = known.entries.keys().copied().collect();
        if !known_ids.is_empty() {
            agg.add_provider(Arc::new(RelayDiscoveryProvider::new(
                relay_addr,
                relay_key.map(str::to_owned),
                known_ids,
            )));
        }
    }

    // Map known paired hosts into TailscaleDiscoveryProvider so Tailscale peers merge by HostID
    let mut ts_provider = TailscaleDiscoveryProvider::new(TailscaleLocalApi::default());
    for entry in known.entries() {
        if let Some(id) = entry.parsed_node_id() {
            ts_provider = ts_provider.with_known_peer(entry.display_name.clone(), id);
            let norm = normalize_host_label(&entry.display_name);
            if !norm.is_empty() && norm != entry.display_name {
                ts_provider = ts_provider.with_known_peer(norm, id);
            }
            if let Some(ts_name) = &entry.tailscale_host_name {
                ts_provider = ts_provider.with_known_peer(ts_name.clone(), id);
            }
        }
    }
    agg.add_provider(Arc::new(ts_provider));

    // Run mDNS/Tailscale/ZeroTier/Relay discovery and concurrent retried UDP probes for saved hosts
    let tcp_probe_timeout =
        mdns_timeout.clamp(Duration::from_millis(400), Duration::from_millis(1100));
    let (discovered_hosts, known_endpoint_probes) = tokio::join!(
        agg.discover_all(),
        probe_known_hosts_concurrently(known, tcp_probe_timeout)
    );

    let mut live_by_id: BTreeMap<NodeId, DiscoveredHost> = BTreeMap::new();
    for host in discovered_hosts {
        live_by_id.insert(host.host_id, host);
    }

    let mut per_host_rtts: BTreeMap<NodeId, BTreeMap<IpAddr, f32>> = BTreeMap::new();
    for (id, map) in &known_endpoint_probes {
        let entry = per_host_rtts.entry(*id).or_default();
        for (&ip, &(_, rtt)) in map {
            entry.insert(ip, rtt);
        }
    }

    // Track IPs already verified unreachable so the secondary unpaired Tailscale scan NEVER
    // re-inserts a powered-off known host as a ghost synthetic peer.
    let mut dead_probed_ips: HashSet<IpAddr> = HashSet::new();

    // Tailscale-only known peers (no LAN mDNS/ZeroTier/static hit) must prove live Host UDP
    // reachability (matching HostID if returned) before showing online.
    let ts_only_ids: Vec<NodeId> = live_by_id
        .iter()
        .filter(|(id, h)| {
            !known_endpoint_probes.contains_key(id)
                && (h.endpoints.is_empty()
                    || h.endpoints
                        .iter()
                        .all(|e| e.source == EndpointSource::Tailscale))
        })
        .map(|(id, _)| *id)
        .collect();
    if !ts_only_ids.is_empty() {
        let mut verify_set = tokio::task::JoinSet::new();
        for id in &ts_only_ids {
            if let Some(h) = live_by_id.get(id) {
                for ep in &h.endpoints {
                    let expected_id = *id;
                    let tcp_addr = ep.tcp_addr;
                    let udp_addr = ep.udp_addr;
                    verify_set.spawn(async move {
                        let rtt = match probe_udp_host_info(udp_addr, tcp_probe_timeout).await {
                            Some((Some(info), _)) if info.host_id != expected_id => None,
                            Some((_, ur)) => Some(ur),
                            None => None,
                        };
                        (expected_id, tcp_addr.ip(), rtt)
                    });
                }
            }
        }
        let mut verified_ts: HashSet<NodeId> = HashSet::new();
        while let Some(res) = verify_set.join_next().await {
            if let Ok((id, ip, hit)) = res {
                if let Some(rtt) = hit {
                    verified_ts.insert(id);
                    per_host_rtts.entry(id).or_default().insert(ip, rtt);
                } else {
                    dead_probed_ips.insert(ip);
                }
            }
        }
        for id in ts_only_ids {
            if !verified_ts.contains(&id) {
                live_by_id.remove(&id);
            }
        }
    }

    // Merge unpaired Tailscale peers ONLY when non-mobile OS + actively replying to UDP ProbePong.
    // When ProbeHostInfo returns the real Ed25519 HostID, merge directly into the existing LAN/ZeroTier
    // host card so multi-IP unpaired machines never duplicate!
    let mut synthetic_ts_ids: HashSet<NodeId> = HashSet::new();
    if let Ok(ts_status) = TailscaleLocalApi::default().status().await {
        let mut existing_ips: HashSet<IpAddr> = live_by_id
            .values()
            .flat_map(|h| h.endpoints.iter().map(|e| e.tcp_addr.ip()))
            .collect();
        existing_ips.extend(dead_probed_ips.iter().copied());
        let probed_peers = probe_unpaired_tailscale_peers(
            ts_status.peers,
            &existing_ips,
            DEFAULT_TCP_PORT,
            DEFAULT_UDP_PORT,
            tcp_probe_timeout,
        )
        .await;

        for (peer, hit_addr, rtt_ms, probe_info) in probed_peers {
            let derp = peer.active_derp_region();
            let mut endpoints = vec![CandidateEndpoint {
                source: EndpointSource::Tailscale,
                tcp_addr: hit_addr,
                udp_addr: SocketAddr::new(hit_addr.ip(), DEFAULT_UDP_PORT),
                tailscale_derp_region: derp.clone(),
            }];
            for ip in &peer.tailscale_ips {
                if *ip != hit_addr.ip() {
                    endpoints.push(CandidateEndpoint {
                        source: EndpointSource::Tailscale,
                        tcp_addr: SocketAddr::new(*ip, hit_addr.port()),
                        udp_addr: SocketAddr::new(*ip, DEFAULT_UDP_PORT),
                        tailscale_derp_region: derp.clone(),
                    });
                }
            }

            let target_id = if let Some(ref info) = probe_info {
                info.host_id
            } else {
                // Legacy host without ProbeHostInfo: check if a live LAN/ZeroTier host shares the
                // exact normalized hostname before falling back to a synthetic DNS-derived NodeId.
                let peer_label = normalize_host_label(&peer.host_name);
                if !peer_label.is_empty()
                    && let Some((&matched_id, _)) = live_by_id
                        .iter()
                        .find(|(_, h)| normalize_host_label(&h.display_name) == peer_label)
                {
                    matched_id
                } else {
                    let synth_id = NodeId::from_ed25519_pubkey(
                        blake3::hash(peer.dns_name.as_bytes()).as_bytes(),
                    );
                    synthetic_ts_ids.insert(synth_id);
                    synth_id
                }
            };

            per_host_rtts
                .entry(target_id)
                .or_default()
                .insert(hit_addr.ip(), rtt_ms);
            let display_name = probe_info
                .as_ref()
                .map(|i| i.display_name.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| peer.host_name.clone());
            let platform_os = probe_info
                .as_ref()
                .map(|i| i.platform_os.clone())
                .filter(|s| !s.trim().is_empty() && s != "unknown")
                .unwrap_or_else(|| {
                    if peer.os.trim().is_empty() {
                        "tailscale".to_owned()
                    } else {
                        peer.os.clone()
                    }
                });

            DiscoveryAggregator::merge_records(
                &mut live_by_id,
                vec![DiscoveredRecord {
                    host_id: target_id,
                    display_name,
                    platform_os,
                    wol_mac: None,
                    endpoints,
                }],
            );
        }
    }

    // Merge persisted saved endpoints into every live host first, then concurrently probe ALL
    // candidate endpoints (including freshly discovered mDNS / ZeroTier IPs) that do not yet have
    // a measured RTT in this refresh cycle so we never borrow another IP's RTT or show stale 2ms.
    let mut missing_endpoints: Vec<(NodeId, SocketAddr, SocketAddr)> = Vec::new();
    for (&id, h) in &mut live_by_id {
        if let Some(entry) = known.entries.get(&id) {
            for saved_ep in entry.all_candidate_endpoints() {
                if !h
                    .endpoints
                    .iter()
                    .any(|e| e.tcp_addr.ip() == saved_ep.tcp_addr.ip())
                {
                    h.endpoints.push(saved_ep);
                }
            }
        }
        let existing_rtts = per_host_rtts.get(&id);
        for ep in &h.endpoints {
            if !existing_rtts.is_some_and(|m| m.contains_key(&ep.tcp_addr.ip())) {
                missing_endpoints.push((id, ep.tcp_addr, ep.udp_addr));
            }
        }
    }
    if !missing_endpoints.is_empty() {
        let extra_budget = tcp_probe_timeout.min(Duration::from_millis(500));
        let mut extra_set = tokio::task::JoinSet::new();
        for (id, tcp_addr, udp_addr) in missing_endpoints {
            extra_set.spawn(async move {
                let rtt = match probe_udp_host_info(udp_addr, extra_budget).await {
                    Some((Some(info), _)) if info.host_id != id => None,
                    Some((_, u)) => Some(u),
                    None => None,
                };
                (id, tcp_addr.ip(), rtt)
            });
        }
        while let Some(res) = extra_set.join_next().await {
            if let Ok((id, ip, Some(rtt))) = res {
                per_host_rtts.entry(id).or_default().insert(ip, rtt);
            }
        }
    }

    // STRICT LIVENESS GATE: Keep entries that either answered a live UDP ProbePong OR were
    // confirmed live on a configured `prismlink-relay` (`RelayTunnel`). Dead ghosts vanish while
    // saved known hosts fall through to the authenticated TLS-TCP / offline loop below.
    live_by_id.retain(|id, h| {
        let has_live_relay = h
            .endpoints
            .iter()
            .any(|e| e.source == EndpointSource::RelayTunnel);
        !h.endpoints.is_empty()
            && (has_live_relay || per_host_rtts.get(id).is_some_and(|rtts| !rtts.is_empty()))
    });

    // For saved known hosts that did NOT answer UDP probes (and have no live Relay entry), run an
    // authenticated TLS 1.3 HostID probe over TCP so firewall-blocked UDP hosts show as
    // "UDP Restricted (TCP Only)" instead of misleadingly "Offline" (still rejecting fake TUN SYN-ACKs).
    let mut tcp_restricted_rtts: BTreeMap<NodeId, BTreeMap<IpAddr, f32>> = BTreeMap::new();
    {
        let mut tcp_set = tokio::task::JoinSet::new();
        for (&id, entry) in &known.entries {
            if live_by_id.contains_key(&id)
                || per_host_rtts.get(&id).is_some_and(|rtts| !rtts.is_empty())
            {
                continue;
            }
            for ep in entry.all_candidate_endpoints() {
                if matches!(ep.source, EndpointSource::RelayTunnel) {
                    continue;
                }
                let tcp_addr = ep.tcp_addr;
                tcp_set.spawn(async move {
                    let rtt = probe_tcp_tls_host_id(tcp_addr, id, Duration::from_millis(450)).await;
                    (id, tcp_addr.ip(), rtt)
                });
            }
        }
        while let Some(res) = tcp_set.join_next().await {
            if let Ok((id, ip, Some(rtt))) = res {
                tcp_restricted_rtts.entry(id).or_default().insert(ip, rtt);
            }
        }
    }

    let mut cards: BTreeMap<NodeId, UnifiedHostCard> = BTreeMap::new();
    for (id, mut h) in live_by_id {
        let known_entry = known.entries.get(&id);
        let endpoint_rtts = per_host_rtts.remove(&id).unwrap_or_default();
        let preferred_ip = known_entry.and_then(|e| e.preferred_ip);
        sort_host_endpoints(&mut h.endpoints, &endpoint_rtts, preferred_ip);

        let wol_mac = h
            .wol_mac
            .or_else(|| known_entry.and_then(KnownHostEntry::parsed_wol_mac));
        let has_lan = h.endpoints.iter().any(|e| {
            let ip = e.tcp_addr.ip();
            !prismlink_net::prober::is_tailscale_cgnat_ip(ip)
                && (e.source == EndpointSource::LanMdns
                    || (e.source == EndpointSource::StaticManual
                        && prismlink_net::prober::is_rfc1918_lan_ip(ip)))
        });
        let has_tailscale_p2p = h
            .endpoints
            .iter()
            .any(|e| e.source == EndpointSource::Tailscale && e.tailscale_derp_region.is_none());
        let has_zerotier = h
            .endpoints
            .iter()
            .any(|e| e.source == EndpointSource::ZeroTier);
        let derp_region = h
            .endpoints
            .iter()
            .find_map(|e| e.tailscale_derp_region.clone());
        // Never borrow another IP's RTT onto an unprobed primary endpoint.
        let probed_rtt = h
            .endpoints
            .first()
            .and_then(|e| endpoint_rtts.get(&e.tcp_addr.ip()).copied());

        cards.insert(
            id,
            UnifiedHostCard {
                host_id: id,
                host_id_synthetic: synthetic_ts_ids.contains(&id) && known_entry.is_none(),
                display_name: known_entry
                    .and_then(|e| e.custom_alias.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or(h.display_name),
                custom_alias: known_entry.and_then(|e| e.custom_alias.clone()),
                tags: known_entry.map(|e| e.tags.clone()).unwrap_or_default(),
                favorite: known_entry.is_some_and(|e| e.favorite),
                notes: known_entry.map(|e| e.notes.clone()).unwrap_or_default(),
                last_connected_unix: known_entry.map(|e| e.last_connected_unix).unwrap_or(0),
                connect_count: known_entry.map(|e| e.connect_count).unwrap_or(0),
                apps: known_entry
                    .map(|e| e.cached_apps.clone())
                    .unwrap_or_default(),
                platform_os: h.platform_os,
                online: true,
                udp_restricted: false,
                rtt_ms: probed_rtt,
                wol_mac,
                endpoints: h.endpoints,
                endpoint_rtts,
                preferred_ip,
                has_lan,
                has_tailscale_p2p,
                has_zerotier,
                derp_region,
                preferred_preset: known_entry
                    .map(|e| e.preferred_preset)
                    .unwrap_or(ScenePreset::FpsEsports),
            },
        );
    }

    // Append saved known hosts (online via direct concurrent TCP/UDP probe when mDNS/ZeroTier
    // broadcast is unavailable, or offline with saved MAC for one-click Wake-on-LAN)
    for (id, entry) in &known.entries {
        if cards.contains_key(id) {
            continue;
        }
        let mut endpoints = entry.all_candidate_endpoints();
        let udp_rtts = per_host_rtts.remove(id).unwrap_or_default();
        let tcp_only_rtts = tcp_restricted_rtts.remove(id).unwrap_or_default();
        let udp_restricted = udp_rtts.is_empty() && !tcp_only_rtts.is_empty();
        let endpoint_rtts = if !udp_rtts.is_empty() {
            udp_rtts
        } else {
            tcp_only_rtts
        };
        let online = !endpoint_rtts.is_empty();
        sort_host_endpoints(&mut endpoints, &endpoint_rtts, entry.preferred_ip);

        let rtt_ms = endpoints
            .first()
            .and_then(|e| endpoint_rtts.get(&e.tcp_addr.ip()).copied());
        let has_lan = endpoints.iter().any(|e| {
            let ip = e.tcp_addr.ip();
            !prismlink_net::prober::is_tailscale_cgnat_ip(ip)
                && (e.source == EndpointSource::LanMdns
                    || (e.source == EndpointSource::StaticManual
                        && prismlink_net::prober::is_rfc1918_lan_ip(ip)))
                && (!online || endpoint_rtts.contains_key(&ip))
        });
        let has_zerotier = endpoints.iter().any(|e| {
            e.source == EndpointSource::ZeroTier
                && (!online || endpoint_rtts.contains_key(&e.tcp_addr.ip()))
        });
        let has_tailscale_p2p = online
            && !has_lan
            && !has_zerotier
            && endpoints.iter().any(|e| {
                e.source == EndpointSource::Tailscale
                    && endpoint_rtts.contains_key(&e.tcp_addr.ip())
            });

        cards.insert(
            *id,
            UnifiedHostCard {
                host_id: *id,
                display_name: entry.effective_name().to_owned(),
                custom_alias: entry.custom_alias.clone(),
                tags: entry.tags.clone(),
                favorite: entry.favorite,
                notes: entry.notes.clone(),
                last_connected_unix: entry.last_connected_unix,
                connect_count: entry.connect_count,
                apps: entry.cached_apps.clone(),
                platform_os: entry.platform_os.clone(),
                online,
                udp_restricted,
                rtt_ms,
                wol_mac: entry.parsed_wol_mac(),
                endpoints,
                endpoint_rtts,
                preferred_ip: entry.preferred_ip,
                has_lan,
                has_tailscale_p2p,
                has_zerotier,
                derp_region: None,
                preferred_preset: entry.preferred_preset,
                host_id_synthetic: false,
            },
        );
    }

    let mut out: Vec<UnifiedHostCard> = cards.into_values().collect();
    out.sort_by(|a, b| {
        b.favorite
            .cmp(&a.favorite)
            .then(b.online.cmp(&a.online))
            .then(b.has_lan.cmp(&a.has_lan))
            .then(b.last_connected_unix.cmp(&a.last_connected_unix))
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
    async fn discover_unified_hosts_probes_saved_known_host_udp_and_rejects_fake_tcp_and_wrong_host_id()
     {
        // 1. Live UDP responder with matching HostID MUST show online.
        let host_id = IdentityKeypair::generate().node_id();
        let udp_sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let live_udp_port = udp_sock.local_addr().unwrap().port();
        let live_addr: SocketAddr = SocketAddr::new("127.0.0.1".parse().unwrap(), 49101);
        let probe_info = ProbeHostInfo {
            host_id,
            tcp_port: 49101,
            display_name: "VM-No-Mdns".into(),
            platform_os: "linux".into(),
        };
        let _udp_task = tokio::spawn(async move {
            let mut buf = [0u8; 1024];
            loop {
                let Ok((n, from)) = udp_sock.recv_from(&mut buf).await else {
                    break;
                };
                let _ = prismlink_net::handle_probe_datagram_with_info(
                    &udp_sock,
                    &buf[..n],
                    from,
                    Some(&probe_info),
                )
                .await;
            }
        });

        // 2. Bare TCP listener with NO UDP responder (simulating Clash/TUN synthetic TCP SYN-ACK
        //    on a powered-off machine!) MUST remain OFFLINE.
        let fake_tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fake_tcp_addr = fake_tcp.local_addr().unwrap();
        let _fake_tcp_task = tokio::spawn(async move {
            loop {
                if fake_tcp.accept().await.is_err() {
                    break;
                }
            }
        });
        let dead_udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let dead_udp_port = dead_udp.local_addr().unwrap().port();
        drop(dead_udp);
        let powered_off_id = IdentityKeypair::generate().node_id();

        // 3. DHCP IP reuse: saved host points to live_udp_port, but the answering HostID differs!
        let stale_dhcp_id = IdentityKeypair::generate().node_id();

        let mut store = KnownHostStore::default();
        store.upsert_connected(
            host_id,
            "VM-No-Mdns",
            "linux",
            live_addr,
            live_udp_port,
            ScenePreset::FpsEsports,
        );
        store.upsert_connected(
            powered_off_id,
            "Powered-Off-TUN-Host",
            "linux",
            fake_tcp_addr,
            dead_udp_port,
            ScenePreset::FpsEsports,
        );
        store.upsert_connected(
            stale_dhcp_id,
            "Stale-DHCP-Host",
            "linux",
            live_addr,
            live_udp_port,
            ScenePreset::FpsEsports,
        );

        let cards =
            discover_unified_hosts_with_options(&store, Duration::from_millis(80), false).await;
        let card = cards
            .iter()
            .find(|c| c.host_id == host_id)
            .expect("saved host must appear");
        assert!(
            card.online,
            "saved host answering UDP ProbePong with matching HostID must be online"
        );
        assert!(card.rtt_ms.is_some(), "UDP probe should populate rtt_ms");
        assert_eq!(card.endpoints[0].tcp_addr, live_addr);
        assert_eq!(card.endpoints[0].udp_addr.port(), live_udp_port);

        let powered_off_card = cards
            .iter()
            .find(|c| c.host_id == powered_off_id)
            .expect("powered-off saved host must still appear as offline card");
        assert!(
            !powered_off_card.online,
            "bare TCP SYN-ACK without live UDP ProbePong must NEVER mark a powered-off host online"
        );

        let stale_dhcp_card = cards
            .iter()
            .find(|c| c.host_id == stale_dhcp_id)
            .expect("stale DHCP host must still appear as offline card");
        assert!(
            !stale_dhcp_card.online,
            "UDP ProbePong from a DIFFERENT HostID (DHCP IP reuse) must NOT mark old host online"
        );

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

    #[test]
    fn address_book_pro_preserves_custom_alias_tags_favorites_across_discovery_upserts() {
        let host_id = IdentityKeypair::generate().node_id();
        let mut store = KnownHostStore::default();
        store.upsert_connected(
            host_id,
            "Host-Default-Name",
            "linux",
            "192.168.1.20:48989".parse().unwrap(),
            48990,
            ScenePreset::FpsEsports,
        );
        assert!(store.update_metadata(
            host_id,
            Some(Some("Living Room 4090".into())),
            Some(vec!["Gaming".into(), "4K".into(), "gaming".into()]),
            Some(true),
            Some("Wake via LAN".into()),
        ));
        store.update_cached_apps(
            host_id,
            vec![
                ("desktop".into(), "Desktop".into()),
                ("steam".into(), "Steam Big Picture".into()),
            ],
        );

        // Discovery broadcast with original hostname must NOT overwrite user custom_alias!
        store.upsert_from_discovered(
            &DiscoveredHost {
                host_id,
                display_name: "Host-Default-Name".into(),
                platform_os: "linux".into(),
                wol_mac: None,
                endpoints: vec![],
            },
            ScenePreset::FpsEsports,
        );
        let e = store.get(&host_id).unwrap();
        assert_eq!(e.effective_name(), "Living Room 4090");
        assert_eq!(e.tags, vec!["Gaming", "4K"]);
        assert!(e.favorite);
        assert_eq!(e.notes, "Wake via LAN");
        assert_eq!(e.cached_apps.len(), 2);
    }

    #[tokio::test]
    async fn probe_unpaired_tailscale_peers_filters_mobile_os_and_closed_ports() {
        let host_id = IdentityKeypair::generate().node_id();
        let udp_sock = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let open_udp_port = udp_sock.local_addr().unwrap().port();
        let probe_info = ProbeHostInfo {
            host_id,
            tcp_port: 49201,
            display_name: "linux-desktop".into(),
            platform_os: "linux".into(),
        };
        let _udp_task = tokio::spawn(async move {
            let mut buf = [0u8; 1024];
            loop {
                let Ok((n, from)) = udp_sock.recv_from(&mut buf).await else {
                    break;
                };
                let _ = prismlink_net::handle_probe_datagram_with_info(
                    &udp_sock,
                    &buf[..n],
                    from,
                    Some(&probe_info),
                )
                .await;
            }
        });

        let dead_udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let closed_udp_port = dead_udp.local_addr().unwrap().port();
        drop(dead_udp);

        let local_ip: IpAddr = "127.0.0.1".parse().unwrap();
        let android_phone = TailscalePeer {
            host_name: "pixel-android".into(),
            dns_name: "pixel-android.tailnet.ts.net.".into(),
            os: "android".into(),
            user_id: 1001,
            tailscale_ips: vec![local_ip],
            cur_addr: None,
            relay: Some("tok".into()),
            online: true,
            active: false,
        };
        let linux_host = TailscalePeer {
            host_name: "linux-desktop".into(),
            dns_name: "linux-desktop.tailnet.ts.net.".into(),
            os: "linux".into(),
            user_id: 1001,
            tailscale_ips: vec![local_ip],
            cur_addr: Some("198.51.100.5:41641".into()),
            relay: None,
            online: true,
            active: true,
        };

        let existing = HashSet::new();
        let hits = probe_unpaired_tailscale_peers(
            vec![android_phone, linux_host.clone()],
            &existing,
            49201,
            open_udp_port,
            Duration::from_millis(200),
        )
        .await;
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].0.host_name, "linux-desktop");
        assert_eq!(hits[0].1.port(), 49201);
        assert_eq!(hits[0].3.as_ref().map(|i| i.host_id), Some(host_id));

        let closed_hits = probe_unpaired_tailscale_peers(
            vec![linux_host],
            &existing,
            49201,
            closed_udp_port,
            Duration::from_millis(120),
        )
        .await;
        assert!(
            closed_hits.is_empty(),
            "desktop without live UDP ProbePong responder must not appear online"
        );
    }

    #[test]
    fn multi_ip_persistence_and_preferred_ip_ordering() {
        let host_id = IdentityKeypair::generate().node_id();
        let mut store = KnownHostStore::default();
        store.upsert_connected(
            host_id,
            "MultiNic-Host",
            "linux",
            "192.168.1.50:48989".parse().unwrap(),
            48990,
            ScenePreset::FpsEsports,
        );
        store.record_host_endpoints(
            host_id,
            &[
                CandidateEndpoint {
                    source: EndpointSource::Tailscale,
                    tcp_addr: "100.64.10.20:48989".parse().unwrap(),
                    udp_addr: "100.64.10.20:48990".parse().unwrap(),
                    tailscale_derp_region: None,
                },
                CandidateEndpoint {
                    source: EndpointSource::ZeroTier,
                    tcp_addr: "10.147.20.42:48989".parse().unwrap(),
                    udp_addr: "10.147.20.42:48990".parse().unwrap(),
                    tailscale_derp_region: None,
                },
            ],
        );
        let zt_ip: IpAddr = "10.147.20.42".parse().unwrap();
        assert!(store.set_preferred_ip(host_id, Some(zt_ip)));

        let tmp = std::env::temp_dir().join(format!(
            "prismlink-multi-ip-test-{}.toml",
            std::process::id()
        ));
        store.save(&tmp).unwrap();
        let reloaded = KnownHostStore::load(&tmp);
        let entry = reloaded.get(&host_id).unwrap();
        assert_eq!(entry.preferred_ip, Some(zt_ip));
        let mut eps = entry.all_candidate_endpoints();
        assert_eq!(eps.len(), 3);

        let mut rtts = BTreeMap::new();
        rtts.insert("192.168.1.50".parse().unwrap(), 1.2);
        rtts.insert("100.64.10.20".parse().unwrap(), 8.5);
        rtts.insert(zt_ip, 6.1);

        // With pinned ZeroTier IP, ZeroTier must sort first.
        sort_host_endpoints(&mut eps, &rtts, entry.preferred_ip);
        assert_eq!(eps[0].tcp_addr.ip(), zt_ip);

        // Without pin (auto Happy Eyeballs), physical LAN wins over ZeroTier & Tailscale.
        sort_host_endpoints(&mut eps, &rtts, None);
        assert_eq!(
            eps[0].tcp_addr.ip(),
            "192.168.1.50".parse::<IpAddr>().unwrap()
        );
        assert_eq!(eps[1].tcp_addr.ip(), zt_ip);
        assert_eq!(
            eps[2].tcp_addr.ip(),
            "100.64.10.20".parse::<IpAddr>().unwrap()
        );

        let _ = std::fs::remove_file(&tmp);
    }

    #[tokio::test]
    async fn authenticated_tls_tcp_probe_marks_udp_restricted_while_rejecting_fake_tcp() {
        let host_id_kp = IdentityKeypair::generate();
        let host_id = host_id_kp.node_id();
        let tls_cfg = prismlink_net::build_tls13_server_config(
            &host_id_kp,
            prismlink_net::PeerTrustPolicy::TofuOrAppAuth,
        )
        .expect("tls server cfg");
        let acceptor = tokio_rustls::TlsAcceptor::from(tls_cfg);

        // Bind a real TLS 1.3 Host TCP listener, and pick a closed UDP port so UDP probe fails.
        let tls_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tls_addr = tls_listener.local_addr().unwrap();
        let closed_udp_port = {
            let s = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            s.local_addr().unwrap().port()
        };

        let accept_task = tokio::spawn(async move {
            for _ in 0..4 {
                if let Ok((stream, _)) = tls_listener.accept().await {
                    let acc = acceptor.clone();
                    tokio::spawn(async move {
                        let _ = acc.accept(stream).await;
                    });
                }
            }
        });

        let mut store = KnownHostStore::default();
        store.upsert_connected(
            host_id,
            "UdpBlocked-Host",
            "linux",
            tls_addr,
            closed_udp_port,
            ScenePreset::FpsEsports,
        );

        // Also register a fake TUN SYN-ACK bare TCP host (never completes TLS 1.3!).
        let fake_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fake_addr = fake_listener.local_addr().unwrap();
        let fake_id = IdentityKeypair::generate().node_id();
        let fake_task = tokio::spawn(async move {
            if let Ok((_stream, _)) = fake_listener.accept().await {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });
        store.upsert_connected(
            fake_id,
            "FakeTun-Host",
            "linux",
            fake_addr,
            closed_udp_port,
            ScenePreset::FpsEsports,
        );

        let cards = discover_unified_hosts_with_relay(
            &store,
            Duration::from_millis(600),
            false,
            None,
            None,
        )
        .await;

        let real_card = cards
            .iter()
            .find(|c| c.host_id == host_id)
            .expect("real host card");
        assert!(
            real_card.online,
            "authenticated TLS 1.3 HostID fallback must mark UDP-blocked host online"
        );
        assert!(
            real_card.udp_restricted,
            "UDP-blocked host verified via TLS TCP fallback must set udp_restricted = true"
        );

        let fake_card = cards
            .iter()
            .find(|c| c.host_id == fake_id)
            .expect("fake host card");
        assert!(
            !fake_card.online,
            "bare non-TLS TCP listener (fake TUN SYN-ACK) must stay offline"
        );
        assert!(!fake_card.udp_restricted);

        accept_task.abort();
        fake_task.abort();
    }
}
