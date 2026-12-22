use std::collections::HashSet;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use prismlink_client_core::{
    ClientSettings, KnownHostStore, default_client_settings_path,
    discover_unified_hosts_with_relay, wake_host_wol,
};
use prismlink_host_core::{
    AdminSessionStateFile, default_admin_session_path, default_host_data_dir,
};
use prismlink_net::{DEFAULT_TCP_PORT, DEFAULT_UDP_PORT, EndpointSource, format_mac};
use prismlink_protocol::{IdentityKeypair, NodeId, PairUriPayload, proto::LinkProfileKind};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostAppWire {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostEndpointWire {
    pub ip: String,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub source: String,
    pub rtt_ms: Option<f32>,
    pub reachable: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCardWire {
    pub host_id: String,
    pub host_id_synthetic: bool,
    pub short_fingerprint: String,
    pub display_name: String,
    pub custom_alias: Option<String>,
    pub tags: Vec<String>,
    pub favorite: bool,
    pub notes: String,
    pub last_connected_unix: u64,
    pub connect_count: u32,
    pub apps: Vec<HostAppWire>,
    pub platform_os: String,
    pub link_kind: String,
    pub rtt_ms: Option<f32>,
    pub derp_region: Option<String>,
    pub primary_tcp_addr: Option<String>,
    pub udp_port: u16,
    pub candidate_addrs: Vec<String>,
    pub endpoints: Vec<HostEndpointWire>,
    pub preferred_ip: Option<String>,
    pub wol_mac: Option<String>,
    pub online: bool,
    pub paired: bool,
    pub is_local_host: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ParsedPairUriWire {
    pub hid: String,
    pub host_name: Option<String>,
    pub addrs: Vec<String>,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub pin: Option<String>,
    pub expires_unix_secs: Option<u64>,
    pub expired: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateKnownHostParams {
    pub host_id: String,
    pub display_name: Option<String>,
    #[serde(default)]
    pub custom_alias: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
    #[serde(default)]
    pub favorite: Option<bool>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub tcp_port: u16,
    #[serde(default)]
    pub udp_port: u16,
    pub wol_mac: Option<String>,
    /// `None` = unchanged; `Some("")` = clear to automatic Happy Eyeballs; `Some("<ip>")` = pin IP.
    #[serde(default)]
    pub preferred_ip: Option<String>,
}

fn read_identity_node_id_from_key_file(path: &Path) -> Option<NodeId> {
    let raw = std::fs::read(path).ok()?;
    if raw.len() != 32 {
        return None;
    }
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&raw);
    Some(IdentityKeypair::from_seed(seed).node_id())
}

/// Collect all known `NodeId`s belonging to THIS machine (active local Host admin session +
/// persisted user Host Ed25519 identity key) without creating any files.
fn collect_local_host_ids() -> HashSet<NodeId> {
    let mut ids = HashSet::new();
    if let Ok(sess) = AdminSessionStateFile::read_from(&default_admin_session_path())
        && let Ok(parsed) = sess.host_id.parse::<NodeId>()
    {
        ids.insert(parsed);
    }
    let key_path = default_host_data_dir().join("host_identity.key");
    if let Some(id) = read_identity_node_id_from_key_file(&key_path) {
        ids.insert(id);
    }
    ids
}

/// Collect local interface IP addresses (plus Tailscale & ZeroTier self IPs) so synthetic/mDNS
/// cards pointing exclusively at this machine are also recognized as local host entries.
pub(crate) async fn collect_local_interface_ips() -> HashSet<IpAddr> {
    let mut ips = HashSet::new();
    for target in [
        "192.168.1.1:53",
        "10.0.0.1:53",
        "172.16.0.1:53",
        "8.8.8.8:53",
    ] {
        if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0")
            && sock.connect(target).is_ok()
            && let Ok(la) = sock.local_addr()
            && !la.ip().is_unspecified()
        {
            ips.insert(la.ip());
        }
    }
    if let Ok(ts) = prismlink_net::TailscaleLocalApi::default().status().await {
        for ip in ts.self_ips {
            ips.insert(ip);
        }
    }
    for ip in prismlink_net::collect_local_zerotier_ips().await {
        ips.insert(ip);
    }
    ips
}

pub(crate) fn is_self_host_card(
    host_id: NodeId,
    candidate_ips: &[IpAddr],
    local_ids: &HashSet<NodeId>,
    local_ips: &HashSet<IpAddr>,
) -> bool {
    if local_ids.contains(&host_id) {
        return true;
    }
    if !candidate_ips.is_empty()
        && candidate_ips
            .iter()
            .all(|ip| ip.is_loopback() || local_ips.contains(ip))
    {
        return true;
    }
    false
}

#[tauri::command]
pub async fn list_hosts(
    enable_lan_mdns: Option<bool>,
    include_self: Option<bool>,
) -> Result<Vec<HostCardWire>, String> {
    let store = KnownHostStore::load(&KnownHostStore::default_path());
    let loaded_settings = ClientSettings::load_from_path(&default_client_settings_path()).ok();
    let show_self = match include_self {
        Some(v) => v,
        None => loaded_settings
            .as_ref()
            .map(|s| s.ui.show_self_in_host_list)
            .unwrap_or(false),
    };
    let relay_server = loaded_settings
        .as_ref()
        .and_then(|s| s.session.relay_server.as_deref());
    let relay_key = loaded_settings
        .as_ref()
        .and_then(|s| s.session.relay_key.as_deref());
    let local_ids = collect_local_host_ids();
    let local_ips = collect_local_interface_ips().await;
    let cards = discover_unified_hosts_with_relay(
        &store,
        Duration::from_millis(900),
        enable_lan_mdns.unwrap_or(true),
        relay_server,
        relay_key,
    )
    .await;
    let out = cards
        .into_iter()
        .filter_map(|card| {
            let endpoint_ips: Vec<IpAddr> =
                card.endpoints.iter().map(|e| e.tcp_addr.ip()).collect();
            let is_local_host =
                is_self_host_card(card.host_id, &endpoint_ips, &local_ids, &local_ips);
            if is_local_host && !show_self {
                return None;
            }
            let primary_ep = card.endpoints.first();
            let derp_region = primary_ep
                .and_then(|e| e.tailscale_derp_region.clone())
                .or_else(|| {
                    card.endpoints
                        .iter()
                        .find_map(|e| e.tailscale_derp_region.clone())
                });
            let link_kind = if !card.online {
                "offline"
            } else if card.udp_restricted {
                "udp_restricted"
            } else if primary_ep.is_some_and(|e| e.source == EndpointSource::RelayTunnel) {
                "relay_tunnel"
            } else if primary_ep
                .and_then(|e| e.tailscale_derp_region.as_ref())
                .is_some()
            {
                "tailscale_derp"
            } else {
                match primary_ep {
                    Some(ep) => match ep.source {
                        EndpointSource::LanMdns => "lan",
                        EndpointSource::ZeroTier => "zerotier",
                        EndpointSource::Tailscale => "tailscale_p2p",
                        EndpointSource::RelayP2p => "relay_p2p",
                        EndpointSource::RelayTunnel => "relay_tunnel",
                        EndpointSource::StaticManual => {
                            let ip = ep.tcp_addr.ip();
                            if prismlink_net::prober::is_tailscale_cgnat_ip(ip) {
                                "tailscale_p2p"
                            } else if prismlink_net::prober::is_rfc1918_lan_ip(ip) {
                                "lan"
                            } else {
                                "wan"
                            }
                        }
                    },
                    None => "lan",
                }
            };
            let endpoints_wire: Vec<HostEndpointWire> = card
                .endpoints
                .iter()
                .map(|ep| {
                    let ip_str = ep.tcp_addr.ip().to_string();
                    let ep_rtt = card.endpoint_rtts.get(&ep.tcp_addr.ip()).copied();
                    let source = if ep.tailscale_derp_region.is_some() {
                        "tailscale_derp"
                    } else {
                        match ep.source {
                            EndpointSource::LanMdns => "lan",
                            EndpointSource::Tailscale => "tailscale_p2p",
                            EndpointSource::ZeroTier => "zerotier",
                            EndpointSource::RelayP2p => "relay_p2p",
                            EndpointSource::RelayTunnel => "relay_tunnel",
                            EndpointSource::StaticManual => {
                                let ip = ep.tcp_addr.ip();
                                if prismlink_net::prober::is_tailscale_cgnat_ip(ip) {
                                    "tailscale_p2p"
                                } else if prismlink_net::prober::is_rfc1918_lan_ip(ip) {
                                    "lan"
                                } else {
                                    "wan"
                                }
                            }
                        }
                    };
                    HostEndpointWire {
                        ip: ip_str,
                        tcp_port: ep.tcp_addr.port(),
                        udp_port: ep.udp_addr.port(),
                        source: source.to_owned(),
                        rtt_ms: ep_rtt,
                        reachable: ep_rtt.is_some(),
                    }
                })
                .collect();
            let os_norm = match card.platform_os.to_ascii_lowercase().as_str() {
                s if s.contains("linux") => "linux",
                s if s.contains("win") => "windows",
                s if s.contains("mac") || s.contains("darwin") => "macos",
                s if s.contains("android") => "android",
                _ => "unknown",
            };
            let _ = LinkProfileKind::LanDirect;
            Some(HostCardWire {
                host_id: card.host_id.to_string(),
                host_id_synthetic: card.host_id_synthetic,
                short_fingerprint: card.host_id.short_fingerprint(),
                display_name: card.display_name,
                custom_alias: card.custom_alias,
                tags: card.tags,
                favorite: card.favorite,
                notes: card.notes,
                last_connected_unix: card.last_connected_unix,
                connect_count: card.connect_count,
                apps: card
                    .apps
                    .into_iter()
                    .map(|(id, name)| HostAppWire { id, name })
                    .collect(),
                platform_os: os_norm.to_owned(),
                link_kind: link_kind.to_owned(),
                rtt_ms: card.rtt_ms,
                derp_region,
                primary_tcp_addr: primary_ep.map(|e| e.tcp_addr.to_string()),
                udp_port: primary_ep
                    .map(|e| e.udp_addr.port())
                    .unwrap_or(DEFAULT_UDP_PORT),
                candidate_addrs: card
                    .endpoints
                    .iter()
                    .map(|e| e.tcp_addr.ip().to_string())
                    .collect(),
                endpoints: endpoints_wire,
                preferred_ip: card.preferred_ip.map(|ip| ip.to_string()),
                wol_mac: card.wol_mac.map(format_mac),
                online: card.online,
                paired: store
                    .entries()
                    .any(|e| e.parsed_node_id() == Some(card.host_id)),
                is_local_host,
            })
        })
        .collect();
    Ok(out)
}

#[tauri::command]
pub async fn update_known_host(params: UpdateKnownHostParams) -> Result<Vec<HostCardWire>, String> {
    let host_id: NodeId = params
        .host_id
        .trim()
        .parse()
        .map_err(|_| format!("Invalid host_id: {}", params.host_id))?;
    let addr_trim = params.address.trim();
    let tcp_addr: Option<SocketAddr> = if addr_trim.is_empty() {
        None
    } else {
        if params.tcp_port == 0 || params.udp_port == 0 {
            return Err("TCP and UDP ports must be between 1 and 65535".to_owned());
        }
        // Strip optional `[ipv6]` brackets or accidental `:port` suffix if user pasted `ip:port`
        let cleaned_host = if addr_trim.starts_with('[') && addr_trim.ends_with(']') {
            &addr_trim[1..addr_trim.len() - 1]
        } else {
            addr_trim
        };
        let resolved = if let Ok(ip) = cleaned_host.parse::<IpAddr>() {
            SocketAddr::new(ip, params.tcp_port)
        } else if let Ok(sock) = addr_trim.parse::<SocketAddr>() {
            SocketAddr::new(sock.ip(), params.tcp_port)
        } else {
            let host_port = format!("{cleaned_host}:{}", params.tcp_port);
            host_port
                .to_socket_addrs()
                .map_err(|e| format!("Invalid host address '{addr_trim}': {e}"))?
                .next()
                .ok_or_else(|| format!("Could not resolve host address '{addr_trim}'"))?
        };
        Some(resolved)
    };

    let wol_mac_norm = match params.wol_mac.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(mac) => {
            let parsed = parse_mac(mac).ok_or_else(|| {
                format!("Invalid WoL MAC address '{mac}' (expected XX:XX:XX:XX:XX:XX)")
            })?;
            Some(format_mac(parsed))
        }
    };

    let path = KnownHostStore::default_path();
    let mut store = KnownHostStore::load(&path);
    let updated_existing = store.update_host_endpoint(
        host_id,
        params.display_name.clone(),
        tcp_addr,
        (params.udp_port > 0).then_some(params.udp_port),
        if params.wol_mac.is_some() {
            Some(wol_mac_norm)
        } else {
            None
        },
    );
    if !updated_existing {
        let Some(tcp_addr) = tcp_addr else {
            return Err(
                "Host is not yet saved locally and has no address; connect or enter an address first."
                    .to_owned(),
            );
        };
        // Host was discovered via mDNS/Tailscale but not yet saved in known_hosts.toml: upsert it
        let name = params
            .display_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("PrismLink Host");
        store.upsert_connected(
            host_id,
            name,
            "prismlink",
            tcp_addr,
            params.udp_port,
            prismlink_media_common::ScenePreset::FpsEsports,
        );
        if let Some(mac) = params
            .wol_mac
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let _ =
                store.update_host_endpoint(host_id, None, None, None, Some(Some(mac.to_owned())));
        }
    }
    let _ = store.update_metadata(
        host_id,
        params.custom_alias.map(|s| {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                Some(t.to_owned())
            }
        }),
        params.tags,
        params.favorite,
        params.notes,
    );
    if let Some(pref_raw) = params.preferred_ip {
        let trimmed = pref_raw.trim();
        let pref = if trimmed.is_empty() {
            None
        } else {
            let parsed_ip: IpAddr = trimmed
                .parse()
                .map_err(|_| format!("Invalid preferred IP address '{trimmed}'"))?;
            Some(parsed_ip)
        };
        let _ = store.set_preferred_ip(host_id, pref);
    }
    let _ = DEFAULT_TCP_PORT;
    store.save(&path).map_err(|e| e.to_string())?;
    list_hosts(None, None).await
}

#[tauri::command]
pub async fn remove_known_host(host_id: String) -> Result<Vec<HostCardWire>, String> {
    let parsed: NodeId = host_id
        .trim()
        .parse()
        .map_err(|_| format!("Invalid host_id: {host_id}"))?;
    let path = KnownHostStore::default_path();
    let mut store = KnownHostStore::load(&path);
    store.remove_host(&parsed);
    store.save(&path).map_err(|e| e.to_string())?;
    list_hosts(None, None).await
}

#[tauri::command]
pub async fn wake_host(mac: String) -> Result<(), String> {
    let bytes = parse_mac(&mac).ok_or_else(|| format!("Invalid MAC address: {mac}"))?;
    wake_host_wol(bytes).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub fn parse_pair_uri_cmd(raw: String) -> Result<ParsedPairUriWire, String> {
    let parsed = PairUriPayload::parse(&raw).map_err(|e| e.to_string())?;
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let expired = parsed.is_expired(now_unix);
    Ok(ParsedPairUriWire {
        hid: parsed.host_id.to_string(),
        host_name: parsed.host_name,
        addrs: parsed.addrs.iter().map(ToString::to_string).collect(),
        tcp_port: parsed.tcp_port,
        udp_port: parsed.udp_port,
        pin: parsed.pin,
        expires_unix_secs: parsed.expires_unix_secs,
        expired,
    })
}

fn parse_mac(s: &str) -> Option<[u8; 6]> {
    let parts: Vec<&str> = s.trim().split([':', '-']).collect();
    if parts.len() != 6 {
        return None;
    }
    let mut out = [0u8; 6];
    for (i, p) in parts.iter().enumerate() {
        out[i] = u8::from_str_radix(p, 16).ok()?;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn self_host_detection_matches_local_host_id_and_local_ips() {
        let self_id = IdentityKeypair::from_seed([7u8; 32]).node_id();
        let remote_id = IdentityKeypair::from_seed([9u8; 32]).node_id();
        let local_ids = HashSet::from([self_id]);
        let local_ips = HashSet::from([IpAddr::V4(Ipv4Addr::new(192, 168, 10, 10))]);

        assert!(is_self_host_card(
            self_id,
            &[IpAddr::V4(Ipv4Addr::new(192, 168, 10, 99))],
            &local_ids,
            &local_ips
        ));
        assert!(is_self_host_card(
            remote_id,
            &[IpAddr::V4(Ipv4Addr::LOCALHOST)],
            &local_ids,
            &local_ips
        ));
        assert!(is_self_host_card(
            remote_id,
            &[IpAddr::V4(Ipv4Addr::new(192, 168, 10, 10))],
            &local_ids,
            &local_ips
        ));
        assert!(!is_self_host_card(
            remote_id,
            &[IpAddr::V4(Ipv4Addr::new(192, 168, 10, 223))],
            &local_ids,
            &local_ips
        ));
    }
}
