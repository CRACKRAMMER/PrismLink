use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use prismlink_client_core::{KnownHostStore, discover_unified_hosts, wake_host_wol};
use prismlink_net::{DEFAULT_TCP_PORT, DEFAULT_UDP_PORT, EndpointSource, format_mac};
use prismlink_protocol::{NodeId, PairUriPayload, proto::LinkProfileKind};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCardWire {
    pub host_id: String,
    pub short_fingerprint: String,
    pub display_name: String,
    pub platform_os: String,
    pub link_kind: String,
    pub rtt_ms: Option<f32>,
    pub derp_region: Option<String>,
    pub primary_tcp_addr: Option<String>,
    pub udp_port: u16,
    pub candidate_addrs: Vec<String>,
    pub wol_mac: Option<String>,
    pub online: bool,
    pub paired: bool,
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
    pub address: String,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub wol_mac: Option<String>,
}

#[tauri::command]
pub async fn list_hosts() -> Result<Vec<HostCardWire>, String> {
    let store = KnownHostStore::load(&KnownHostStore::default_path());
    let cards = discover_unified_hosts(&store, Duration::from_millis(550)).await;
    let out = cards
        .into_iter()
        .map(|card| {
            let primary_ep = card.endpoints.first();
            let derp_region = card
                .endpoints
                .iter()
                .find_map(|e| e.tailscale_derp_region.clone());
            let link_kind = if !card.online {
                "offline"
            } else if derp_region.is_some() {
                "tailscale_derp"
            } else if card.endpoints.iter().any(|e| {
                e.source == EndpointSource::LanMdns || e.source == EndpointSource::StaticManual
            }) {
                "lan"
            } else {
                "tailscale_p2p"
            };
            let os_norm = match card.platform_os.to_ascii_lowercase().as_str() {
                s if s.contains("linux") => "linux",
                s if s.contains("win") => "windows",
                s if s.contains("mac") || s.contains("darwin") => "macos",
                _ => "unknown",
            };
            let _ = LinkProfileKind::LanDirect;
            HostCardWire {
                host_id: card.host_id.to_string(),
                short_fingerprint: card.host_id.short_fingerprint(),
                display_name: card.display_name,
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
                wol_mac: card.wol_mac.map(format_mac),
                online: card.online,
                paired: store
                    .entries()
                    .any(|e| e.parsed_node_id() == Some(card.host_id)),
            }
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
    if params.tcp_port == 0 || params.udp_port == 0 {
        return Err("TCP and UDP ports must be between 1 and 65535".to_owned());
    }
    let addr_trim = params.address.trim();
    if addr_trim.is_empty() {
        return Err("Host IP address or hostname cannot be empty".to_owned());
    }
    // Strip optional `[ipv6]` brackets or accidental `:port` suffix if user pasted `ip:port`
    let cleaned_host = if addr_trim.starts_with('[') && addr_trim.ends_with(']') {
        &addr_trim[1..addr_trim.len() - 1]
    } else {
        addr_trim
    };
    let tcp_addr: SocketAddr = if let Ok(ip) = cleaned_host.parse::<IpAddr>() {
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
    if !store.update_host_endpoint(
        host_id,
        params.display_name.clone(),
        Some(tcp_addr),
        Some(params.udp_port),
        Some(wol_mac_norm),
    ) {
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
    let _ = DEFAULT_TCP_PORT;
    store.save(&path).map_err(|e| e.to_string())?;
    list_hosts().await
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
    list_hosts().await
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
