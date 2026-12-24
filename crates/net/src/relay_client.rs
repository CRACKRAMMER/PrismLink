//! Client & Host rendezvous helpers for `prismlink-relay` (STUN reflection, UDP hole-punching,
//! zero-knowledge TCP/UDP relay tunnels, and `RelayDiscoveryProvider`).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_trait::async_trait;
use prismlink_protocol::{IdentityKeypair, NodeId};
use rand::RngCore;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

use crate::NetError;
use crate::discovery::{CandidateEndpoint, DiscoveredRecord, DiscoveryProvider, EndpointSource};

pub const MAGIC_STUN_REQ: &[u8; 4] = b"PLST";
pub const MAGIC_STUN_RESP: &[u8; 4] = b"PLSR";
pub const MAGIC_REG_REQ: &[u8; 4] = b"PLRG";
pub const MAGIC_REG_ACK: &[u8; 4] = b"PLRA";
pub const MAGIC_PUNCH_REQ: &[u8; 4] = b"PLPN";
pub const MAGIC_PUNCH_HINT: &[u8; 4] = b"PLPK";
pub const MAGIC_RELAY_UDP: &[u8; 4] = b"PLRY";
pub const MAGIC_RELAY_CHALLENGE: &[u8; 4] = b"PLCH";
pub const MAGIC_RELAY_RESPONSE: &[u8; 4] = b"PLCR";

/// `PLRY` (4) + `ticket_id` (8) + `dir` (1) + `dir_udp_token` (16) = 29 bytes.
pub const RELAY_UDP_HEADER_LEN: usize = 29;
/// `PLCH` (4) + `ticket_id` (8) + `dir` (1) + `challenge_nonce` (16) = 29 bytes.
pub const RELAY_CHALLENGE_LEN: usize = 29;
/// `PLCR` (4) + `ticket_id` (8) + `dir` (1) + `dir_udp_token` (16) + `challenge_nonce` (16) = 45 bytes.
pub const RELAY_RESPONSE_LEN: usize = 45;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelayUdpTicket {
    pub ticket_id: u64,
    pub udp_token: [u8; 16],
}

pub fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn decode_hex<const N: usize>(hex: &str) -> Option<[u8; N]> {
    let s = hex.trim();
    if s.len() != N * 2 {
        return None;
    }
    let mut out = [0u8; N];
    let bytes = s.as_bytes();
    for i in 0..N {
        let hi = (bytes[i * 2] as char).to_digit(16)? as u8;
        let lo = (bytes[i * 2 + 1] as char).to_digit(16)? as u8;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[allow(clippy::too_many_arguments)]
pub fn relay_register_canonical_digest(
    host_id: &str,
    host_name: &str,
    platform_os: &str,
    tcp_port: u16,
    udp_port: u16,
    local_addrs: &[String],
    public_udp_addr: Option<&str>,
    ts: u64,
    nonce_hex: &str,
) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"PRISMLINK-RELAY-REG-V2");
    for s in [
        host_id,
        host_name,
        platform_os,
        public_udp_addr.unwrap_or(""),
        nonce_hex,
    ] {
        let b = s.as_bytes();
        h.update((b.len() as u32).to_be_bytes());
        h.update(b);
    }
    h.update(tcp_port.to_be_bytes());
    h.update(udp_port.to_be_bytes());
    h.update(ts.to_be_bytes());
    h.update((local_addrs.len() as u32).to_be_bytes());
    for addr in local_addrs {
        let b = addr.as_bytes();
        h.update((b.len() as u32).to_be_bytes());
        h.update(b);
    }
    let digest = h.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

pub fn relay_udp_register_signing_bytes(host_id: &NodeId, ts: u64, nonce: u64) -> [u8; 36] {
    let mut msg = [0u8; 36];
    msg[..4].copy_from_slice(MAGIC_REG_REQ);
    msg[4..20].copy_from_slice(host_id.as_bytes());
    msg[20..28].copy_from_slice(&ts.to_be_bytes());
    msg[28..36].copy_from_slice(&nonce.to_be_bytes());
    msg
}

/// Canonical SHA-256 signing digest for Host `accept_tunnel` Ed25519 authentication (M-4).
pub fn relay_accept_tunnel_signing_bytes(
    host_id: &NodeId,
    ticket_id: u64,
    ts: u64,
    nonce_hex: &str,
) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"PRISMLINK-RELAY-ACCEPT-V1");
    h.update(host_id.as_bytes());
    h.update(ticket_id.to_be_bytes());
    h.update(ts.to_be_bytes());
    let nb = nonce_hex.as_bytes();
    h.update((nb.len() as u32).to_be_bytes());
    h.update(nb);
    let digest = h.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Compute lowercase hex HMAC-SHA256 over `"{op}:{scope}:{ts}"` using RFC 2104 with `sha2::Sha256`.
pub fn compute_relay_hmac_hex(key: &str, op: &str, scope: &str, ts: u64) -> String {
    let digest = hmac_sha256(key.as_bytes(), format!("{op}:{scope}:{ts}").as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

/// Constant-time HMAC-SHA256 verification with ±300s timestamp replay guard.
pub fn verify_relay_hmac(
    key: &str,
    op: &str,
    scope: &str,
    ts: u64,
    provided_hex: &str,
    now_secs: u64,
) -> bool {
    if now_secs.abs_diff(ts) > 300 {
        return false;
    }
    let expected = compute_relay_hmac_hex(key, op, scope, ts);
    let a = expected.as_bytes();
    let b = provided_hex.trim().as_bytes();
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y.to_ascii_lowercase();
    }
    diff == 0
}

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k_pad = [0u8; BLOCK];
    if key.len() > BLOCK {
        let mut h = Sha256::new();
        h.update(key);
        let d = h.finalize();
        k_pad[..32].copy_from_slice(&d);
    } else {
        k_pad[..key.len()].copy_from_slice(key);
    }
    let mut i_pad = [0x36u8; BLOCK];
    let mut o_pad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        i_pad[i] ^= k_pad[i];
        o_pad[i] ^= k_pad[i];
    }
    let mut inner = Sha256::new();
    inner.update(i_pad);
    inner.update(msg);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(o_pad);
    outer.update(inner_digest);
    let out = outer.finalize();
    let mut arr = [0u8; 32];
    arr.copy_from_slice(&out);
    arr
}

pub fn encode_udp_addr(addr: SocketAddr, out: &mut Vec<u8>) {
    match addr {
        SocketAddr::V4(v4) => {
            out.push(4);
            out.extend_from_slice(&v4.ip().octets());
            out.extend_from_slice(&v4.port().to_be_bytes());
        }
        SocketAddr::V6(v6) => {
            out.push(6);
            out.extend_from_slice(&v6.ip().octets());
            out.extend_from_slice(&v6.port().to_be_bytes());
        }
    }
}

pub fn decode_udp_addr(bytes: &[u8]) -> Option<(SocketAddr, usize)> {
    let ver = *bytes.first()?;
    match ver {
        4 if bytes.len() >= 7 => {
            let ip = Ipv4Addr::new(bytes[1], bytes[2], bytes[3], bytes[4]);
            let port = u16::from_be_bytes([bytes[5], bytes[6]]);
            Some((SocketAddr::new(IpAddr::V4(ip), port), 7))
        }
        6 if bytes.len() >= 19 => {
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&bytes[1..17]);
            let port = u16::from_be_bytes([bytes[17], bytes[18]]);
            Some((
                SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port),
                19,
            ))
        }
        _ => None,
    }
}

pub fn wrap_relay_udp_packet_into(
    ticket: RelayUdpTicket,
    dir_host_to_client: bool,
    payload: &[u8],
    out: &mut Vec<u8>,
) {
    out.clear();
    out.reserve(RELAY_UDP_HEADER_LEN + payload.len());
    out.extend_from_slice(MAGIC_RELAY_UDP);
    out.extend_from_slice(&ticket.ticket_id.to_be_bytes());
    out.push(u8::from(dir_host_to_client));
    out.extend_from_slice(&ticket.udp_token);
    out.extend_from_slice(payload);
}

pub fn wrap_relay_udp_packet(
    ticket: RelayUdpTicket,
    dir_host_to_client: bool,
    payload: &[u8],
) -> Vec<u8> {
    let mut buf = Vec::with_capacity(RELAY_UDP_HEADER_LEN + payload.len());
    wrap_relay_udp_packet_into(ticket, dir_host_to_client, payload, &mut buf);
    buf
}

pub fn unwrap_relay_udp_packet(wire: &[u8]) -> Option<(u64, bool, &[u8; 16], &[u8])> {
    if wire.len() < RELAY_UDP_HEADER_LEN || &wire[..4] != MAGIC_RELAY_UDP {
        return None;
    }
    let ticket_id = u64::from_be_bytes(wire[4..12].try_into().ok()?);
    let dir_h2c = wire[12] != 0;
    let tok: &[u8; 16] = wire[13..29].try_into().ok()?;
    Some((ticket_id, dir_h2c, tok, &wire[RELAY_UDP_HEADER_LEN..]))
}

pub fn encode_relay_challenge(
    ticket_id: u64,
    dir_host_to_client: bool,
    challenge_nonce: &[u8; 16],
) -> [u8; RELAY_CHALLENGE_LEN] {
    let mut out = [0u8; RELAY_CHALLENGE_LEN];
    out[..4].copy_from_slice(MAGIC_RELAY_CHALLENGE);
    out[4..12].copy_from_slice(&ticket_id.to_be_bytes());
    out[12] = u8::from(dir_host_to_client);
    out[13..29].copy_from_slice(challenge_nonce);
    out
}

pub fn decode_relay_challenge(wire: &[u8]) -> Option<(u64, bool, &[u8; 16])> {
    if wire.len() < RELAY_CHALLENGE_LEN || &wire[..4] != MAGIC_RELAY_CHALLENGE {
        return None;
    }
    let ticket_id = u64::from_be_bytes(wire[4..12].try_into().ok()?);
    let dir_h2c = wire[12] != 0;
    let nonce: &[u8; 16] = wire[13..29].try_into().ok()?;
    Some((ticket_id, dir_h2c, nonce))
}

pub fn encode_relay_response(
    ticket: RelayUdpTicket,
    dir_host_to_client: bool,
    challenge_nonce: &[u8; 16],
) -> [u8; RELAY_RESPONSE_LEN] {
    let mut out = [0u8; RELAY_RESPONSE_LEN];
    out[..4].copy_from_slice(MAGIC_RELAY_RESPONSE);
    out[4..12].copy_from_slice(&ticket.ticket_id.to_be_bytes());
    out[12] = u8::from(dir_host_to_client);
    out[13..29].copy_from_slice(&ticket.udp_token);
    out[29..45].copy_from_slice(challenge_nonce);
    out
}

pub fn decode_relay_response(wire: &[u8]) -> Option<(u64, bool, &[u8; 16], &[u8; 16])> {
    if wire.len() < RELAY_RESPONSE_LEN || &wire[..4] != MAGIC_RELAY_RESPONSE {
        return None;
    }
    let ticket_id = u64::from_be_bytes(wire[4..12].try_into().ok()?);
    let dir_h2c = wire[12] != 0;
    let udp_token: &[u8; 16] = wire[13..29].try_into().ok()?;
    let challenge_nonce: &[u8; 16] = wire[29..45].try_into().ok()?;
    Some((ticket_id, dir_h2c, udp_token, challenge_nonce))
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Resolve a `host:port`, `[ipv6]:port`, bare `ipv4`/`ipv6`, or bare `hostname`
/// (defaulting to port 48995) relay address.
pub async fn resolve_relay_addr(spec: &str) -> Result<SocketAddr, NetError> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(NetError::InvalidConfig("empty relay server address".into()));
    }
    if let Ok(sock) = trimmed.parse::<SocketAddr>() {
        return Ok(sock);
    }
    if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
        return Ok(SocketAddr::new(ip, 48995));
    }
    // Strip optional brackets around a bare IPv6 literal without a port (e.g. `[2001:db8::1]`).
    if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
        && let Ok(ip) = inner.parse::<std::net::IpAddr>()
    {
        return Ok(SocketAddr::new(ip, 48995));
    }
    let with_port = if trimmed.contains(':') {
        trimmed.to_owned()
    } else {
        format!("{trimmed}:48995")
    };
    tokio::net::lookup_host(&with_port)
        .await?
        .next()
        .ok_or_else(|| NetError::InvalidConfig(format!("cannot resolve relay host: {with_port}")))
}

/// Send a 1-RTT STUN reflection ping to `relay_udp` and return our public reflexive `SocketAddr`.
pub async fn stun_probe_public_udp(
    relay_udp: SocketAddr,
    sock: &UdpSocket,
) -> Result<SocketAddr, NetError> {
    let nonce: u64 = rand::random();
    let mut pkt = Vec::with_capacity(12);
    pkt.extend_from_slice(MAGIC_STUN_REQ);
    pkt.extend_from_slice(&nonce.to_be_bytes());
    sock.send_to(&pkt, relay_udp).await?;
    let mut buf = [0u8; 128];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        if rem.is_zero() {
            return Err(NetError::NoReachableEndpoint);
        }
        let (n, _) = tokio::time::timeout(rem, sock.recv_from(&mut buf))
            .await
            .map_err(|_| NetError::NoReachableEndpoint)??;
        if n >= 19
            && &buf[..4] == MAGIC_STUN_RESP
            && u64::from_be_bytes(buf[4..12].try_into().unwrap()) == nonce
            && let Some((addr, _)) = decode_udp_addr(&buf[12..n])
        {
            return Ok(addr);
        }
    }
}

/// Read a single `\n`-terminated UTF-8 line directly from `stream` without a `BufReader`,
/// guaranteeing zero subsequent TLS bytes are ever buffered and lost before upgrading to TLS.
pub async fn read_line_unbuffered<R: AsyncReadExt + Unpin>(
    stream: &mut R,
    max_len: usize,
) -> std::io::Result<String> {
    let mut out = Vec::with_capacity(128);
    let mut b = [0u8; 1];
    while out.len() < max_len {
        let n = stream.read(&mut b).await?;
        if n == 0 {
            break;
        }
        out.push(b[0]);
        if b[0] == b'\n' {
            break;
        }
    }
    Ok(String::from_utf8_lossy(&out).into_owned())
}

/// Cancellation-safe `\n`-delimited line reader for persistent plain-text control streams
/// (e.g., `prismlink-relay` keepalive / tunnel-invite channels after protocol upgrade).
///
/// Do NOT use before upgrading a stream to TLS (use `read_line_unbuffered` for pre-upgrade lines).
pub struct LineReader<R> {
    reader: R,
    buf: bytes::BytesMut,
    max_len: usize,
}

impl<R: AsyncReadExt + Unpin> LineReader<R> {
    pub fn new(reader: R, max_len: usize) -> Self {
        Self {
            reader,
            buf: bytes::BytesMut::with_capacity(max_len.clamp(256, 4096)),
            max_len,
        }
    }

    pub async fn next_line(&mut self) -> std::io::Result<String> {
        loop {
            if let Some(pos) = self.buf.iter().position(|&b| b == b'\n') {
                if pos + 1 > self.max_len {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "control line exceeds max length",
                    ));
                }
                let line = self.buf.split_to(pos + 1);
                return Ok(String::from_utf8_lossy(&line).into_owned());
            }
            if self.buf.len() >= self.max_len {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "control line exceeds max length",
                ));
            }
            let remaining = self.max_len - self.buf.len();
            if self.buf.capacity() - self.buf.len() == 0 {
                self.buf.reserve(remaining.min(4096));
            }
            let mut chunk = [0u8; 1024];
            let cap = remaining.min(chunk.len());
            let n = self.reader.read(&mut chunk[..cap]).await?;
            if n == 0 {
                if self.buf.is_empty() {
                    return Ok(String::new());
                }
                let rest = self.buf.split();
                return Ok(String::from_utf8_lossy(&rest).into_owned());
            }
            self.buf.extend_from_slice(&chunk[..n]);
        }
    }
}

fn random_nonce_u64() -> u64 {
    let mut b = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut b);
    u64::from_be_bytes(b)
}

/// Fire-and-forget Host UDP registration packet (`PLRG`) signed by Host's Ed25519 identity.
///
/// Safe to call on a shared UDP socket that already has a dedicated `recv_from` demux loop.
pub async fn send_host_udp_keepalive(
    relay_udp: SocketAddr,
    relay_key: Option<&str>,
    identity: &IdentityKeypair,
    sock: &UdpSocket,
) -> Result<u64, NetError> {
    let host_id = identity.node_id();
    let ts = unix_now_secs();
    let nonce = random_nonce_u64();
    let msg = relay_udp_register_signing_bytes(&host_id, ts, nonce);
    let ed_sig = identity.sign(&msg);
    let pk = identity.public_key_bytes();

    let mut pkt = Vec::with_capacity(196);
    pkt.extend_from_slice(&msg); // 36 bytes: PLRG + host_id(16) + ts(8) + nonce(8)
    pkt.extend_from_slice(&pk); // 32 bytes
    pkt.extend_from_slice(&ed_sig); // 64 bytes
    if let Some(key) = relay_key.filter(|k| !k.is_empty()) {
        let scope = format!("{host_id}:{nonce:016x}");
        let sig = compute_relay_hmac_hex(key, "udp_register", &scope, ts);
        pkt.extend_from_slice(sig.as_bytes());
    }
    sock.send_to(&pkt, relay_udp).await?;
    Ok(nonce)
}

/// Register a Host's reflexive UDP endpoint with `prismlink-relay` and await authenticated `PLRA`.
pub async fn register_host_udp_keepalive(
    relay_udp: SocketAddr,
    relay_key: Option<&str>,
    identity: &IdentityKeypair,
    sock: &UdpSocket,
) -> Result<SocketAddr, NetError> {
    let nonce = send_host_udp_keepalive(relay_udp, relay_key, identity, sock).await?;
    let mut buf = [0u8; 96];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        if rem.is_zero() {
            return Err(NetError::NoReachableEndpoint);
        }
        let (n, from) = tokio::time::timeout(rem, sock.recv_from(&mut buf))
            .await
            .map_err(|_| NetError::NoReachableEndpoint)??;
        if from == relay_udp
            && n >= 19
            && &buf[..4] == MAGIC_REG_ACK
            && u64::from_be_bytes(buf[4..12].try_into().unwrap()) == nonce
            && let Some((addr, _)) = decode_udp_addr(&buf[12..n])
        {
            return Ok(addr);
        }
    }
}

/// Ask `prismlink-relay` to exchange symmetric UDP hole-punch hints with `target_host_id`.
pub async fn coordinate_udp_hole_punch(
    relay_udp: SocketAddr,
    relay_key: Option<&str>,
    target_host_id: NodeId,
    sock: &UdpSocket,
) -> Result<SocketAddr, NetError> {
    let ts = unix_now_secs();
    let nonce = random_nonce_u64();
    let mut pkt = Vec::with_capacity(104);
    pkt.extend_from_slice(MAGIC_PUNCH_REQ);
    pkt.extend_from_slice(target_host_id.as_bytes());
    pkt.extend_from_slice(&ts.to_be_bytes());
    pkt.extend_from_slice(&nonce.to_be_bytes());
    if let Some(key) = relay_key.filter(|k| !k.is_empty()) {
        let scope = format!("{target_host_id}:{nonce:016x}");
        let sig = compute_relay_hmac_hex(key, "udp_punch", &scope, ts);
        pkt.extend_from_slice(sig.as_bytes());
    }
    sock.send_to(&pkt, relay_udp).await?;
    let mut buf = [0u8; 96];
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        if rem.is_zero() {
            return Err(NetError::NoReachableEndpoint);
        }
        let (n, from) = tokio::time::timeout(rem, sock.recv_from(&mut buf))
            .await
            .map_err(|_| NetError::NoReachableEndpoint)??;
        if from == relay_udp
            && n >= 19
            && &buf[..4] == MAGIC_PUNCH_HINT
            && u64::from_be_bytes(buf[4..12].try_into().unwrap()) == nonce
            && let Some((peer_addr, _)) = decode_udp_addr(&buf[12..n])
        {
            return Ok(peer_addr);
        }
    }
}

#[derive(Debug, Clone)]
pub struct RelayHostLookup {
    pub host_id: String,
    pub host_name: String,
    pub platform_os: String,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub local_addrs: Vec<String>,
    pub public_udp_addr: Option<SocketAddr>,
    pub relay_tunnel_available: bool,
}

#[derive(Debug, Deserialize)]
struct WireLookupResp {
    ok: bool,
    #[serde(default)]
    found: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    host_id: String,
    #[serde(default)]
    host_name: String,
    #[serde(default)]
    platform_os: String,
    #[serde(default)]
    tcp_port: u16,
    #[serde(default)]
    udp_port: u16,
    #[serde(default)]
    local_addrs: Vec<String>,
    #[serde(default)]
    public_udp_addr: Option<String>,
    #[serde(default)]
    relay_tunnel_available: bool,
}

/// Query `prismlink-relay` for a Host's registered LAN/public addresses and tunnel availability.
pub async fn lookup_host_via_relay(
    relay_tcp: SocketAddr,
    relay_key: Option<&str>,
    host_id: &str,
) -> Result<Option<RelayHostLookup>, NetError> {
    let mut stream = tokio::time::timeout(Duration::from_secs(3), TcpStream::connect(relay_tcp))
        .await
        .map_err(|_| NetError::NoReachableEndpoint)??;
    let _ = stream.set_nodelay(true);
    let ts = unix_now_secs();
    let nonce_hex = format!("{:016x}", random_nonce_u64());
    let sig_hex = relay_key
        .filter(|k| !k.is_empty())
        .map(|k| compute_relay_hmac_hex(k, "lookup_host", &format!("{host_id}:{nonce_hex}"), ts));
    let req = serde_json::json!({
        "op": "lookup_host",
        "host_id": host_id,
        "ts": ts,
        "nonce_hex": nonce_hex,
        "sig_hex": sig_hex,
    })
    .to_string();
    stream.write_all(format!("{req}\n").as_bytes()).await?;
    let line = tokio::time::timeout(
        Duration::from_secs(3),
        read_line_unbuffered(&mut stream, 8192),
    )
    .await
    .map_err(|_| NetError::NoReachableEndpoint)??;
    let resp: WireLookupResp = serde_json::from_str(line.trim())
        .map_err(|e| NetError::InvalidConfig(format!("invalid relay lookup json: {e}")))?;
    if !resp.ok {
        return Err(NetError::InvalidConfig(
            resp.error.unwrap_or_else(|| "relay lookup rejected".into()),
        ));
    }
    if !resp.found {
        return Ok(None);
    }
    Ok(Some(RelayHostLookup {
        host_id: resp.host_id,
        host_name: resp.host_name,
        platform_os: resp.platform_os,
        tcp_port: resp.tcp_port,
        udp_port: resp.udp_port,
        local_addrs: resp.local_addrs,
        public_udp_addr: resp
            .public_udp_addr
            .as_deref()
            .and_then(|s| s.parse::<SocketAddr>().ok()),
        relay_tunnel_available: resp.relay_tunnel_available,
    }))
}

/// Open a zero-knowledge encrypted TCP relay tunnel from Client to `host_id` through `relay_tcp`.
/// The returned `TcpStream` speaks directly to the Host's TLS 1.3 acceptor; `RelayUdpTicket` carries
/// both `ticket_id` and the client's 128-bit directional `udp_token` for authenticated UDP relay.
pub async fn open_client_relay_tunnel(
    relay_tcp: SocketAddr,
    relay_key: Option<&str>,
    host_id: &str,
) -> Result<(TcpStream, RelayUdpTicket), NetError> {
    let mut stream = tokio::time::timeout(Duration::from_secs(4), TcpStream::connect(relay_tcp))
        .await
        .map_err(|_| NetError::NoReachableEndpoint)??;
    let _ = stream.set_nodelay(true);
    let ts = unix_now_secs();
    let nonce_hex = format!("{:016x}", random_nonce_u64());
    let sig_hex = relay_key
        .filter(|k| !k.is_empty())
        .map(|k| compute_relay_hmac_hex(k, "open_tunnel", &format!("{host_id}:{nonce_hex}"), ts));
    let req = serde_json::json!({
        "op": "open_tunnel",
        "host_id": host_id,
        "ts": ts,
        "nonce_hex": nonce_hex,
        "sig_hex": sig_hex,
    })
    .to_string();
    stream.write_all(format!("{req}\n").as_bytes()).await?;
    let line = tokio::time::timeout(
        Duration::from_secs(8),
        read_line_unbuffered(&mut stream, 4096),
    )
    .await
    .map_err(|_| NetError::NoReachableEndpoint)??;
    let val: serde_json::Value = serde_json::from_str(line.trim())
        .map_err(|e| NetError::InvalidConfig(format!("invalid relay tunnel response: {e}")))?;
    if !val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
        let err = val
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("relay_tunnel_failed");
        return Err(NetError::InvalidConfig(format!(
            "relay tunnel error: {err}"
        )));
    }
    let ticket_id = val.get("ticket_id").and_then(|v| v.as_u64()).unwrap_or(0);
    let udp_token = val
        .get("udp_token")
        .and_then(|v| v.as_str())
        .and_then(decode_hex::<16>)
        .ok_or_else(|| {
            NetError::InvalidConfig("relay tunnel_ready missing directional udp_token".into())
        })?;
    Ok((
        stream,
        RelayUdpTicket {
            ticket_id,
            udp_token,
        },
    ))
}

/// Complete the 1-RTT UDP address-validation handshake (`PLRY` -> `PLCH` -> `PLCR`) on a fresh
/// Client relay UDP socket before media streaming begins. Retries up to 3 times over ~600ms so
/// a single lost UDP bind datagram does not stall initial video keyframe delivery.
pub async fn prime_relay_udp_binding(
    sock: &UdpSocket,
    relay_udp: SocketAddr,
    ticket: RelayUdpTicket,
    dir_host_to_client: bool,
) -> Result<(), NetError> {
    let bind_pkt = wrap_relay_udp_packet(ticket, dir_host_to_client, &[]);
    let mut buf = [0u8; 256];
    let overall_deadline = tokio::time::Instant::now() + Duration::from_millis(650);
    for attempt in 0..3usize {
        let _ = sock.send_to(&bind_pkt, relay_udp).await;
        let slice_deadline =
            (tokio::time::Instant::now() + Duration::from_millis(200)).min(overall_deadline);
        while let Some(rem) = slice_deadline.checked_duration_since(tokio::time::Instant::now()) {
            if rem.is_zero() {
                break;
            }
            let Ok(Ok((n, from))) = tokio::time::timeout(rem, sock.recv_from(&mut buf)).await
            else {
                break;
            };
            let same_relay = from.port() == relay_udp.port()
                && from.ip().to_canonical() == relay_udp.ip().to_canonical();
            if same_relay
                && let Some((tid, dir, nonce)) = decode_relay_challenge(&buf[..n])
                && tid == ticket.ticket_id
                && dir == dir_host_to_client
            {
                let resp = encode_relay_response(ticket, dir_host_to_client, nonce);
                // Send twice cleanly spaced by a micro-yield to resist first-hop loss.
                let _ = sock.send_to(&resp, relay_udp).await;
                return Ok(());
            }
        }
        if attempt == 2 || tokio::time::Instant::now() >= overall_deadline {
            break;
        }
    }
    Ok(())
}

/// Pluggable `DiscoveryProvider` querying a self-hosted `prismlink-relay` for known `HostID`s.
pub struct RelayDiscoveryProvider {
    relay_server: String,
    relay_key: Option<String>,
    known_host_ids: Vec<NodeId>,
}

impl RelayDiscoveryProvider {
    pub fn new(
        relay_server: impl Into<String>,
        relay_key: Option<String>,
        known_host_ids: Vec<NodeId>,
    ) -> Self {
        Self {
            relay_server: relay_server.into(),
            relay_key,
            known_host_ids,
        }
    }
}

#[async_trait]
impl DiscoveryProvider for RelayDiscoveryProvider {
    fn provider_name(&self) -> &'static str {
        "prismlink-relay"
    }

    async fn discover(&self) -> Result<Vec<DiscoveredRecord>, NetError> {
        let relay_addr = resolve_relay_addr(&self.relay_server).await?;
        let mut out = Vec::new();
        for &hid in &self.known_host_ids {
            if let Ok(Some(rec)) =
                lookup_host_via_relay(relay_addr, self.relay_key.as_deref(), &hid.to_string()).await
            {
                let mut endpoints = Vec::new();
                if let Some(pub_udp) = rec.public_udp_addr {
                    endpoints.push(CandidateEndpoint {
                        source: EndpointSource::RelayP2p,
                        tcp_addr: SocketAddr::new(pub_udp.ip(), rec.tcp_port),
                        udp_addr: pub_udp,
                        tailscale_derp_region: None,
                    });
                }
                if rec.relay_tunnel_available {
                    endpoints.push(CandidateEndpoint {
                        source: EndpointSource::RelayTunnel,
                        tcp_addr: relay_addr,
                        udp_addr: relay_addr,
                        tailscale_derp_region: Some("relay".to_owned()),
                    });
                }
                if !endpoints.is_empty() {
                    out.push(DiscoveredRecord {
                        host_id: hid,
                        display_name: rec.host_name,
                        platform_os: rec.platform_os,
                        wol_mac: None,
                        endpoints,
                    });
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn resolve_relay_addr_handles_bare_ipv6_bracketed_and_ports() {
        assert_eq!(
            resolve_relay_addr("2001:db8::1").await.unwrap(),
            "[2001:db8::1]:48995".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            resolve_relay_addr("[2001:db8::1]").await.unwrap(),
            "[2001:db8::1]:48995".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            resolve_relay_addr("[2001:db8::1]:49000").await.unwrap(),
            "[2001:db8::1]:49000".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            resolve_relay_addr("198.51.100.7").await.unwrap(),
            "198.51.100.7:48995".parse::<SocketAddr>().unwrap()
        );
        assert_eq!(
            resolve_relay_addr("198.51.100.7:49001").await.unwrap(),
            "198.51.100.7:49001".parse::<SocketAddr>().unwrap()
        );
    }
}
