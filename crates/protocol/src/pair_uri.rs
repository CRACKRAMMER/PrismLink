use std::net::IpAddr;

use serde::{Deserialize, Serialize};

use crate::{NodeId, ProtocolError};

/// Maximum number of prioritized candidate IP addresses embedded inside a pairing QR URI
/// (keeps QR code version/density low so mobile cameras scan effortlessly).
pub const MAX_PAIR_URI_ADDRS: usize = 4;

/// Compact cross-platform pairing URI (`prismlink://pair?v=1&hid=...&addrs=...&pin=...`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairUriPayload {
    pub host_id: NodeId,
    pub host_name: Option<String>,
    /// Prioritized candidate IPs (capped to `MAX_PAIR_URI_ADDRS`: LAN IPv4 -> Tailscale 100.x -> IPv6).
    pub addrs: Vec<IpAddr>,
    pub tcp_port: u16,
    pub udp_port: u16,
    /// Optional 6-digit one-time pairing PIN.
    pub pin: Option<String>,
    /// Optional Unix epoch expiration timestamp (seconds).
    pub expires_unix_secs: Option<u64>,
}

impl PairUriPayload {
    /// Select up to `MAX_PAIR_URI_ADDRS` highest-priority candidate addresses:
    /// 1. Private LAN IPv4 (up to 2)
    /// 2. Tailscale CGNAT `100.64.0.0/10` IPv4 (up to 1)
    /// 3. Remaining non-loopback / global IPv4 or IPv6 (up to cap)
    /// 4. Loopback fallback only if no other addresses exist.
    pub fn prioritize_addrs(candidates: &[IpAddr]) -> Vec<IpAddr> {
        let mut lan_v4 = Vec::new();
        let mut ts_v4 = Vec::new();
        let mut other_v4 = Vec::new();
        let mut v6 = Vec::new();
        let mut loopback = Vec::new();

        for &ip in candidates {
            if ip.is_unspecified() {
                continue;
            }
            if ip.is_loopback() {
                if !loopback.contains(&ip) {
                    loopback.push(ip);
                }
                continue;
            }
            match ip {
                IpAddr::V4(v4) => {
                    let oct = v4.octets();
                    if oct[0] == 100 && (oct[1] & 0xC0) == 64 {
                        if !ts_v4.contains(&ip) {
                            ts_v4.push(ip);
                        }
                    } else if v4.is_private() {
                        if !lan_v4.contains(&ip) {
                            lan_v4.push(ip);
                        }
                    } else if !v4.is_link_local() && !other_v4.contains(&ip) {
                        other_v4.push(ip);
                    }
                }
                IpAddr::V6(v6_addr) => {
                    // Skip link-local fe80:: which requires a scope ID
                    if (v6_addr.segments()[0] & 0xFFC0) != 0xFE80 && !v6.contains(&ip) {
                        v6.push(ip);
                    }
                }
            }
        }

        let mut out = Vec::with_capacity(MAX_PAIR_URI_ADDRS);
        for ip in lan_v4.into_iter().take(2) {
            if out.len() < MAX_PAIR_URI_ADDRS {
                out.push(ip);
            }
        }
        for ip in ts_v4.into_iter().take(1) {
            if out.len() < MAX_PAIR_URI_ADDRS {
                out.push(ip);
            }
        }
        for ip in other_v4.into_iter().chain(v6) {
            if out.len() < MAX_PAIR_URI_ADDRS && !out.contains(&ip) {
                out.push(ip);
            }
        }
        if out.is_empty() {
            for ip in loopback.into_iter().take(1) {
                out.push(ip);
            }
        }
        out
    }

    /// Encode into compact `prismlink://pair?v=1&...` URI string.
    pub fn to_uri(&self) -> String {
        let mut parts = Vec::with_capacity(7);
        parts.push("v=1".to_owned());
        parts.push(format!("hid={}", encode_node_id_b64url(&self.host_id)));
        if let Some(name) = &self.host_name {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                let clipped: String = trimmed.chars().take(32).collect();
                parts.push(format!("name={}", percent_encode(&clipped)));
            }
        }
        let capped = Self::prioritize_addrs(&self.addrs);
        if !capped.is_empty() {
            let joined = capped
                .iter()
                .map(|ip| match ip {
                    IpAddr::V4(v4) => v4.to_string(),
                    IpAddr::V6(v6) => format!("[{v6}]"),
                })
                .collect::<Vec<_>>()
                .join(",");
            parts.push(format!("addrs={}", percent_encode(&joined)));
        }
        if self.tcp_port != 48989 {
            parts.push(format!("tcp={}", self.tcp_port));
        }
        if self.udp_port != 48990 {
            parts.push(format!("udp={}", self.udp_port));
        }
        if let Some(pin) = &self.pin {
            let clean: String = pin.chars().filter(|c| c.is_ascii_digit()).take(6).collect();
            if clean.len() == 6 {
                parts.push(format!("pin={clean}"));
            }
        }
        if let Some(exp) = self.expires_unix_secs {
            parts.push(format!("exp={exp}"));
        }
        format!("prismlink://pair?{}", parts.join("&"))
    }

    /// Parse a `prismlink://pair?...` URI (supports both compact v1 `hid=` Base64URL and legacy `host=pl-...`).
    pub fn parse(raw: &str) -> Result<Self, ProtocolError> {
        let trimmed = raw.trim();
        let query = trimmed.strip_prefix("prismlink://pair?").ok_or_else(|| {
            ProtocolError::InvalidPayload("URI must start with prismlink://pair?".into())
        })?;

        let mut host_id: Option<NodeId> = None;
        let mut host_name: Option<String> = None;
        let mut addrs: Vec<IpAddr> = Vec::new();
        let mut tcp_port: u16 = 48989;
        let mut udp_port: u16 = 48990;
        let mut pin: Option<String> = None;
        let mut expires_unix_secs: Option<u64> = None;

        for pair in query.split('&') {
            let Some((k, v)) = pair.split_once('=') else {
                continue;
            };
            let decoded = percent_decode(v);
            match k {
                "hid" | "host" => {
                    host_id = Some(parse_compact_or_full_node_id(&decoded)?);
                }
                "name" => {
                    let clean: String = decoded
                        .chars()
                        .filter(|c| !c.is_control())
                        .collect::<String>()
                        .trim()
                        .chars()
                        .take(64)
                        .collect();
                    if !clean.is_empty() {
                        host_name = Some(clean);
                    }
                }
                "addrs" => {
                    for token in decoded.split(',').take(MAX_PAIR_URI_ADDRS) {
                        let cleaned = token.trim().trim_start_matches('[').trim_end_matches(']');
                        if let Ok(ip) = cleaned.parse::<IpAddr>()
                            && !ip.is_unspecified()
                            && !ip.is_multicast()
                            && !addrs.contains(&ip)
                        {
                            addrs.push(ip);
                        }
                    }
                }
                "tcp" => {
                    let p = decoded
                        .parse::<u16>()
                        .map_err(|_| ProtocolError::InvalidPayload("invalid tcp port".into()))?;
                    if p == 0 {
                        return Err(ProtocolError::InvalidPayload("invalid tcp port 0".into()));
                    }
                    tcp_port = p;
                }
                "udp" => {
                    let p = decoded
                        .parse::<u16>()
                        .map_err(|_| ProtocolError::InvalidPayload("invalid udp port".into()))?;
                    if p == 0 {
                        return Err(ProtocolError::InvalidPayload("invalid udp port 0".into()));
                    }
                    udp_port = p;
                }
                "pin" => {
                    let digits: String = decoded.chars().filter(|c| c.is_ascii_digit()).collect();
                    if digits.len() != 6 {
                        return Err(ProtocolError::InvalidPayload(
                            "pairing PIN must be 6 digits".into(),
                        ));
                    }
                    pin = Some(digits);
                }
                "exp" => {
                    expires_unix_secs = Some(decoded.parse::<u64>().map_err(|_| {
                        ProtocolError::InvalidPayload("invalid exp timestamp".into())
                    })?);
                }
                _ => {}
            }
        }

        let host_id = host_id
            .ok_or_else(|| ProtocolError::InvalidPayload("missing hid in pair URI".into()))?;
        Ok(Self {
            host_id,
            host_name,
            addrs,
            tcp_port,
            udp_port,
            pin,
            expires_unix_secs,
        })
    }

    pub fn is_expired(&self, now_unix_secs: u64) -> bool {
        self.expires_unix_secs
            .is_some_and(|exp| now_unix_secs > exp)
    }
}

/// Encode 16-byte `NodeId` as unpadded RFC 4648 Base64URL (22 ASCII chars).
pub fn encode_node_id_b64url(id: &NodeId) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let bytes = id.as_bytes();
    let mut out = String::with_capacity(22);
    let mut i = 0;
    while i + 3 <= bytes.len() {
        let n = ((bytes[i] as u32) << 16) | ((bytes[i + 1] as u32) << 8) | (bytes[i + 2] as u32);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        out.push(TABLE[(n & 0x3F) as usize] as char);
        i += 3;
    }
    // 16 % 3 == 1 remaining byte -> 2 base64url chars
    let n = (bytes[15] as u32) << 16;
    out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
    out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
    out
}

fn decode_b64url_16(s: &str) -> Result<[u8; 16], ProtocolError> {
    if s.len() != 22 {
        return Err(ProtocolError::InvalidIdentity(format!(
            "compact hid must be 22 base64url chars, got {}",
            s.len()
        )));
    }
    let val = |c: u8| -> Result<u32, ProtocolError> {
        match c {
            b'A'..=b'Z' => Ok((c - b'A') as u32),
            b'a'..=b'z' => Ok((c - b'a' + 26) as u32),
            b'0'..=b'9' => Ok((c - b'0' + 52) as u32),
            b'-' => Ok(62),
            b'_' => Ok(63),
            _ => Err(ProtocolError::InvalidIdentity(
                "invalid base64url char in hid".into(),
            )),
        }
    };
    let raw = s.as_bytes();
    let mut out = [0u8; 16];
    let mut o = 0;
    for chunk in raw[..20].as_chunks::<4>().0 {
        let n = (val(chunk[0])? << 18)
            | (val(chunk[1])? << 12)
            | (val(chunk[2])? << 6)
            | val(chunk[3])?;
        out[o] = ((n >> 16) & 0xFF) as u8;
        out[o + 1] = ((n >> 8) & 0xFF) as u8;
        out[o + 2] = (n & 0xFF) as u8;
        o += 3;
    }
    let n = (val(raw[20])? << 18) | (val(raw[21])? << 12);
    out[15] = ((n >> 16) & 0xFF) as u8;
    Ok(out)
}

pub fn parse_compact_or_full_node_id(s: &str) -> Result<NodeId, ProtocolError> {
    if s.len() == 22 && !s.starts_with("pl-") {
        return Ok(NodeId::from_bytes(decode_b64url_16(s)?));
    }
    s.parse::<NodeId>()
}

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b',' | b':') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(v) = u8::from_str_radix(hex, 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::IdentityKeypair;

    #[test]
    fn pair_uri_compact_encoding_caps_addrs_and_roundtrips() {
        let host_id = IdentityKeypair::generate().node_id();
        let all_addrs: Vec<IpAddr> = vec![
            "127.0.0.1".parse().unwrap(),
            "192.168.1.10".parse().unwrap(),
            "10.0.0.5".parse().unwrap(),
            "172.16.0.9".parse().unwrap(),
            "100.88.12.34".parse().unwrap(),
            "2001:db8::1".parse().unwrap(),
            "fe80::1".parse().unwrap(),
        ];

        let payload = PairUriPayload {
            host_id,
            host_name: Some("Linux 工作站".into()),
            addrs: all_addrs,
            tcp_port: 48989,
            udp_port: 48990,
            pin: Some("482910".into()),
            expires_unix_secs: Some(1_800_000_060),
        };

        let uri = payload.to_uri();
        assert!(uri.starts_with("prismlink://pair?v=1&hid="));
        assert!(uri.len() < 180, "QR payload should stay compact: {uri}");

        let parsed = PairUriPayload::parse(&uri).unwrap();
        assert_eq!(parsed.host_id, host_id);
        assert_eq!(parsed.host_name.as_deref(), Some("Linux 工作站"));
        assert_eq!(parsed.pin.as_deref(), Some("482910"));
        assert_eq!(parsed.tcp_port, 48989);
        assert_eq!(parsed.udp_port, 48990);
        assert_eq!(parsed.addrs.len(), MAX_PAIR_URI_ADDRS);
        // Priority order: LAN IPv4 (max 2), Tailscale 100.x (max 1), then IPv6
        assert_eq!(parsed.addrs[0], "192.168.1.10".parse::<IpAddr>().unwrap());
        assert_eq!(parsed.addrs[1], "10.0.0.5".parse::<IpAddr>().unwrap());
        assert_eq!(parsed.addrs[2], "100.88.12.34".parse::<IpAddr>().unwrap());
        assert_eq!(parsed.addrs[3], "2001:db8::1".parse::<IpAddr>().unwrap());
        assert!(!parsed.is_expired(1_800_000_050));
        assert!(parsed.is_expired(1_800_000_061));
    }

    #[test]
    fn pair_uri_parses_legacy_host_format() {
        let host_id = IdentityKeypair::generate().node_id();
        let legacy = format!("prismlink://pair?host={host_id}&pin=123456");
        let parsed = PairUriPayload::parse(&legacy).unwrap();
        assert_eq!(parsed.host_id, host_id);
        assert_eq!(parsed.pin.as_deref(), Some("123456"));
    }
}
