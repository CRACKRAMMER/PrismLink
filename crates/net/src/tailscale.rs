use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};

use serde::Deserialize;

use crate::NetError;

/// Parsed Tailscale LocalAPI `/localapi/v0/status` summary.
#[derive(Debug, Clone)]
pub struct TailscaleStatus {
    pub backend_state: String,
    pub self_user_id: i64,
    pub self_dns_name: String,
    pub self_ips: Vec<IpAddr>,
    /// True if the local Host node carries Tailscale ACL `Tags` (shared synthetic `tagged-devices` UID).
    pub self_is_tagged: bool,
    pub peers: Vec<TailscalePeer>,
}

/// Information about a single peer discovered via Tailscale LocalAPI.
#[derive(Debug, Clone)]
pub struct TailscalePeer {
    pub host_name: String,
    pub dns_name: String,
    pub os: String,
    pub user_id: i64,
    pub tailscale_ips: Vec<IpAddr>,
    /// Non-empty when direct WireGuard P2P endpoint is active (e.g., `203.0.113.5:41641`).
    pub cur_addr: Option<String>,
    /// Home/active DERP region code (e.g., `hkg`, `tok`, `sfo`).
    pub relay: Option<String>,
    pub online: bool,
    pub active: bool,
}

impl TailscalePeer {
    /// Returns `false` for mobile/appliance OSes that never run `prismlink-host`.
    pub fn supports_host_daemon(&self) -> bool {
        !matches!(
            self.os.trim().to_ascii_lowercase().as_str(),
            "android" | "ios" | "tvos" | "ipados"
        )
    }

    /// Returns `Some(region)` if this peer currently has no direct P2P `CurAddr` and is relayed via DERP.
    pub fn active_derp_region(&self) -> Option<String> {
        if self.cur_addr.as_deref().is_some_and(|s| !s.is_empty()) {
            None
        } else {
            self.relay.clone().filter(|r| !r.is_empty())
        }
    }

    pub fn is_direct_p2p(&self) -> bool {
        self.cur_addr.as_deref().is_some_and(|s| !s.is_empty())
    }
}

/// Identity returned by Tailscale LocalAPI `/localapi/v0/whois?addr=<ip:port>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailscaleWhoIs {
    pub user_id: i64,
    pub login_name: String,
    pub display_name: String,
    pub node_name: String,
    pub is_shared_in: bool,
    /// True if peer carries Tailscale ACL `Tags` or `login_name == "tagged-devices"`.
    pub is_tagged: bool,
}

#[derive(Deserialize)]
struct RawStatus {
    #[serde(rename = "BackendState", default)]
    backend_state: String,
    #[serde(rename = "Self")]
    self_node: Option<RawPeer>,
    #[serde(rename = "Peer", default)]
    peers: HashMap<String, RawPeer>,
}

#[derive(Deserialize)]
struct RawPeer {
    #[serde(rename = "HostName", default)]
    host_name: String,
    #[serde(rename = "DNSName", default)]
    dns_name: String,
    #[serde(rename = "OS", default)]
    os: String,
    #[serde(rename = "UserID", default)]
    user_id: i64,
    #[serde(rename = "TailscaleIPs", default)]
    tailscale_ips: Vec<String>,
    #[serde(rename = "CurAddr", default)]
    cur_addr: String,
    #[serde(rename = "Relay", default)]
    relay: String,
    #[serde(rename = "Online", default)]
    online: bool,
    #[serde(rename = "Active", default)]
    active: bool,
    #[serde(rename = "Tags", default)]
    tags: Vec<String>,
}

#[derive(Deserialize)]
struct RawWhoIs {
    #[serde(rename = "Node")]
    node: Option<RawWhoIsNode>,
    #[serde(rename = "UserProfile")]
    user_profile: Option<RawUserProfile>,
}

#[derive(Deserialize)]
struct RawWhoIsNode {
    #[serde(rename = "Name", default)]
    name: String,
    #[serde(rename = "Hostinfo")]
    hostinfo: Option<serde_json::Value>,
    #[serde(rename = "CapMap")]
    cap_map: Option<HashMap<String, serde_json::Value>>,
    #[serde(rename = "ShareeNode", default)]
    sharee_node: bool,
    #[serde(rename = "Tags", default)]
    tags: Vec<String>,
}

#[derive(Deserialize)]
struct RawUserProfile {
    #[serde(rename = "ID", default)]
    id: i64,
    #[serde(rename = "LoginName", default)]
    login_name: String,
    #[serde(rename = "DisplayName", default)]
    display_name: String,
}

pub fn parse_status_json(json_str: &str) -> Result<TailscaleStatus, NetError> {
    let raw: RawStatus = serde_json::from_str(json_str)
        .map_err(|e| NetError::TailscaleApi(format!("invalid status json: {e}")))?;

    let (self_user_id, self_dns_name, self_ips, self_is_tagged) = if let Some(s) = raw.self_node {
        (
            s.user_id,
            s.dns_name,
            s.tailscale_ips
                .into_iter()
                .filter_map(|ip| ip.parse::<IpAddr>().ok())
                .collect(),
            !s.tags.is_empty(),
        )
    } else {
        (0, String::new(), Vec::new(), false)
    };

    let peers = raw
        .peers
        .into_values()
        .map(|p| TailscalePeer {
            host_name: p.host_name,
            dns_name: p.dns_name,
            os: p.os,
            user_id: p.user_id,
            tailscale_ips: p
                .tailscale_ips
                .into_iter()
                .filter_map(|ip| ip.parse::<IpAddr>().ok())
                .collect(),
            cur_addr: (!p.cur_addr.is_empty()).then_some(p.cur_addr),
            relay: (!p.relay.is_empty()).then_some(p.relay),
            online: p.online,
            active: p.active,
        })
        .collect();

    Ok(TailscaleStatus {
        backend_state: raw.backend_state,
        self_user_id,
        self_dns_name,
        self_ips,
        self_is_tagged,
        peers,
    })
}

pub fn parse_whois_json(json_str: &str) -> Result<TailscaleWhoIs, NetError> {
    let raw: RawWhoIs = serde_json::from_str(json_str)
        .map_err(|e| NetError::TailscaleApi(format!("invalid whois json: {e}")))?;
    let user = raw
        .user_profile
        .ok_or_else(|| NetError::TailscaleApi("missing UserProfile in whois response".into()))?;
    let node = raw.node;
    let (node_name, is_shared_in, node_has_tags) = match node {
        Some(n) => {
            let _ = (&n.hostinfo, &n.cap_map);
            (n.name, n.sharee_node, !n.tags.is_empty())
        }
        None => (String::new(), false, false),
    };
    let is_tagged = node_has_tags || user.login_name.eq_ignore_ascii_case("tagged-devices");
    Ok(TailscaleWhoIs {
        user_id: user.id,
        login_name: user.login_name,
        display_name: user.display_name,
        node_name,
        is_shared_in,
        is_tagged,
    })
}

/// Cross-platform client for the local Tailscale daemon (`tailscaled`) LocalAPI.
#[derive(Debug, Clone)]
pub struct TailscaleLocalApi {
    #[cfg_attr(not(unix), allow(dead_code))]
    socket_path: String,
}

impl Default for TailscaleLocalApi {
    fn default() -> Self {
        let socket_path = std::env::var("TS_SOCKET")
            .unwrap_or_else(|_| "/var/run/tailscale/tailscaled.sock".to_owned());
        Self { socket_path }
    }
}

impl TailscaleLocalApi {
    pub fn with_socket_path(socket_path: impl Into<String>) -> Self {
        Self {
            socket_path: socket_path.into(),
        }
    }

    pub async fn status(&self) -> Result<TailscaleStatus, NetError> {
        let body = self.get_localapi("/localapi/v0/status").await?;
        parse_status_json(&body)
    }

    pub async fn whois(&self, peer_addr: SocketAddr) -> Result<TailscaleWhoIs, NetError> {
        let path = format!("/localapi/v0/whois?addr={peer_addr}");
        let body = self.get_localapi(&path).await?;
        parse_whois_json(&body)
    }

    #[cfg(unix)]
    async fn get_localapi(&self, path: &str) -> Result<String, NetError> {
        use std::time::Duration;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::UnixStream;

        const LOCALAPI_TIMEOUT: Duration = Duration::from_secs(3);
        const LOCALAPI_MAX_BYTES: u64 = 256 * 1024;

        let deadline = tokio::time::Instant::now() + LOCALAPI_TIMEOUT;
        let mut stream = tokio::time::timeout_at(deadline, UnixStream::connect(&self.socket_path))
            .await
            .map_err(|_| NetError::TailscaleApi("tailscaled LocalAPI connect timed out".into()))?
            .map_err(|e| {
                NetError::TailscaleApi(format!(
                    "cannot connect to tailscaled socket '{}': {e}",
                    self.socket_path
                ))
            })?;

        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: local-tailscaled.sock\r\nConnection: close\r\n\r\n"
        );
        tokio::time::timeout_at(deadline, stream.write_all(req.as_bytes()))
            .await
            .map_err(|_| NetError::TailscaleApi("tailscaled LocalAPI write timed out".into()))??;

        let mut resp = Vec::new();
        tokio::time::timeout_at(
            deadline,
            stream.take(LOCALAPI_MAX_BYTES + 1).read_to_end(&mut resp),
        )
        .await
        .map_err(|_| NetError::TailscaleApi("tailscaled LocalAPI read timed out".into()))??;
        if resp.len() as u64 > LOCALAPI_MAX_BYTES {
            return Err(NetError::TailscaleApi(
                "tailscaled LocalAPI response exceeded 256 KiB cap".into(),
            ));
        }
        parse_http_response_body(&resp)
    }

    #[cfg(not(unix))]
    async fn get_localapi(&self, _path: &str) -> Result<String, NetError> {
        Err(NetError::TailscaleApi(
            "Windows Named Pipe LocalAPI transport will be wired in Phase 2".into(),
        ))
    }
}

/// Minimal HTTP/1.1 response parser supporting both Content-Length and chunked transfer encoding
/// returned by `tailscaled` LocalAPI over Unix domain sockets.
#[cfg(any(unix, test))]
#[cfg_attr(not(unix), allow(dead_code))]
pub(crate) fn parse_http_response_body(raw: &[u8]) -> Result<String, NetError> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| NetError::TailscaleApi("malformed HTTP response from tailscaled".into()))?;
    let header_str = std::str::from_utf8(&raw[..split])
        .map_err(|e| NetError::TailscaleApi(format!("non-utf8 HTTP header: {e}")))?;

    let status_line = header_str.lines().next().unwrap_or("");
    if !status_line.contains(" 200 ") {
        return Err(NetError::TailscaleApi(format!(
            "tailscaled returned non-200 status: {status_line}"
        )));
    }

    let is_chunked = header_str.lines().any(|l| {
        l.to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
    });
    let body = &raw[split + 4..];

    let decoded = if is_chunked {
        decode_chunked_body(body)?
    } else {
        body.to_vec()
    };

    String::from_utf8(decoded)
        .map_err(|e| NetError::TailscaleApi(format!("non-utf8 tailscaled JSON body: {e}")))
}

#[cfg(any(unix, test))]
#[cfg_attr(not(unix), allow(dead_code))]
fn decode_chunked_body(mut data: &[u8]) -> Result<Vec<u8>, NetError> {
    let mut out = Vec::new();
    loop {
        let crlf = data
            .windows(2)
            .position(|w| w == b"\r\n")
            .ok_or_else(|| NetError::TailscaleApi("truncated HTTP chunk size".into()))?;
        let size_str = std::str::from_utf8(&data[..crlf])
            .map_err(|e| NetError::TailscaleApi(e.to_string()))?
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let chunk_len = usize::from_str_radix(size_str, 16)
            .map_err(|e| NetError::TailscaleApi(format!("invalid chunk size '{size_str}': {e}")))?;
        data = &data[crlf + 2..];
        if chunk_len == 0 {
            break;
        }
        if chunk_len
            .checked_add(2)
            .is_none_or(|need| data.len() < need)
        {
            return Err(NetError::TailscaleApi(
                "truncated HTTP chunk payload".into(),
            ));
        }
        out.extend_from_slice(&data[..chunk_len]);
        data = &data[chunk_len + 2..];
    }
    Ok(out)
}
