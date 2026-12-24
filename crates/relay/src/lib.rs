//! PrismLink self-hosted zero-knowledge rendezvous, STUN hole-punching & encrypted relay server.
//!
//! Security & privacy invariants:
//! - Never terminates TLS 1.3 or sees Ed25519 private keys / AES-128-GCM session keys.
//! - Optional `--relay-key` enforces constant-time HMAC-SHA256 auth + 300s timestamp window
//!   to prevent unauthorized third-party bandwidth abuse.
//! - Bounded host registry, tunnel registry, and per-IP rate limiting prevent memory/CPU DoS.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::str::FromStr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use prismlink_net::relay_client::{
    LineReader, MAGIC_PUNCH_HINT, MAGIC_PUNCH_REQ, MAGIC_REG_ACK, MAGIC_REG_REQ,
    MAGIC_RELAY_RESPONSE, MAGIC_RELAY_UDP, MAGIC_STUN_REQ, MAGIC_STUN_RESP, RELAY_UDP_HEADER_LEN,
    constant_time_eq, decode_hex, decode_relay_response, decode_udp_addr, encode_hex,
    encode_relay_challenge, encode_udp_addr, read_line_unbuffered,
    relay_accept_tunnel_signing_bytes, relay_register_canonical_digest,
    relay_udp_register_signing_bytes, unwrap_relay_udp_packet, verify_relay_hmac,
};
use prismlink_net::{RECOMMENDED_UDP_BUF_BYTES, bind_tuned_udp_socket};
use prismlink_protocol::{IdentityKeypair, NodeId};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{Semaphore, mpsc, oneshot, watch};
use tracing::{debug, info, warn};

pub const DEFAULT_RELAY_PORT: u16 = 48995;
const HOST_TTL: Duration = Duration::from_secs(90);
const TUNNEL_WAIT_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_CONTROL_LINE_BYTES: usize = 8192;
const MAX_KEEPALIVE_LINE_BYTES: usize = 1024;
const MAX_RELAY_UDP_DATAGRAM: usize = 1280;
const MAX_RATE_LIMIT_IPS: usize = 8192;
const MAX_SEEN_NONCES: usize = 16_384;
const MAX_SEEN_PUNCH_NONCES: usize = 8_192;
const MAX_OPEN_RELAY_HOSTS_PER_IP: usize = 16;
const NONCE_TTL: Duration = Duration::from_secs(610);
const MAX_TCP_CONNS_PER_IP: usize = 32;
const CONTROL_WRITE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone)]
pub struct RelayConfig {
    pub bind_addr: SocketAddr,
    pub relay_key: Option<String>,
    pub max_hosts: usize,
    pub max_tunnels: usize,
}

impl Default for RelayConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), DEFAULT_RELAY_PORT),
            relay_key: None,
            max_hosts: 4096,
            max_tunnels: 512,
        }
    }
}

#[derive(Debug, Clone)]
struct RegisteredHost {
    host_id: String,
    host_node_id: NodeId,
    pubkey: [u8; 32],
    host_name: String,
    platform_os: String,
    tcp_port: u16,
    udp_port: u16,
    local_addrs: Vec<String>,
    public_udp_addr: Option<SocketAddr>,
    registered_ip: IpAddr,
    last_seen: Instant,
    conn_gen: u64,
    control_tx: Option<mpsc::Sender<String>>,
}

struct AcceptedHostTunnel {
    stream: TcpStream,
    _conn_permit: tokio::sync::OwnedSemaphorePermit,
    _ip_guard: PerIpTcpGuard,
}

struct PendingTcpTunnel {
    expected_host_id: NodeId,
    expected_host_pubkey: [u8; 32],
    host_stream_tx: Option<oneshot::Sender<AcceptedHostTunnel>>,
    created_at: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NonceCheckResult {
    Accepted,
    Replayed,
    CapacityFull,
}

struct PerIpTcpGuard {
    state: Arc<RelayState>,
    ip: IpAddr,
}

impl Drop for PerIpTcpGuard {
    fn drop(&mut self) {
        let mut map = self.state.per_ip_tcp.lock().unwrap();
        if let Some(count) = map.get_mut(&self.ip) {
            if *count <= 1 {
                map.remove(&self.ip);
            } else {
                *count -= 1;
            }
        }
    }
}

#[derive(Debug, Clone)]
struct PendingUdpEndpoint {
    candidate_addr: SocketAddr,
    challenge_nonce: [u8; 16],
    issued_at: Instant,
}

#[derive(Debug, Clone)]
struct UdpRelayPair {
    client_udp_token: [u8; 16],
    host_udp_token: [u8; 16],
    client_addr: Option<SocketAddr>,
    host_addr: Option<SocketAddr>,
    pending_client: Option<PendingUdpEndpoint>,
    pending_host: Option<PendingUdpEndpoint>,
    last_challenge_client: Option<Instant>,
    last_challenge_host: Option<Instant>,
    last_activity: Instant,
    tcp_tunnel_active: bool,
}

struct UdpPairGuard {
    state: Arc<RelayState>,
    ticket_id: u64,
}

impl Drop for UdpPairGuard {
    fn drop(&mut self) {
        self.state.udp_pairs.lock().unwrap().remove(&self.ticket_id);
    }
}

struct RelayState {
    config: RelayConfig,
    hosts: Mutex<HashMap<String, RegisteredHost>>,
    pending_tunnels: Mutex<HashMap<u64, PendingTcpTunnel>>,
    udp_pairs: Mutex<HashMap<u64, UdpRelayPair>>,
    rate_limit: Mutex<HashMap<IpAddr, (Instant, u32)>>,
    udp_rate_limit: Mutex<HashMap<IpAddr, (Instant, u32)>>,
    seen_nonces: Mutex<HashMap<[u8; 16], Instant>>,
    seen_punch_nonces: Mutex<HashMap<[u8; 16], Instant>>,
    per_ip_tcp: Mutex<HashMap<IpAddr, usize>>,
    active_tunnel_sem: Arc<Semaphore>,
    tcp_conn_sem: Arc<Semaphore>,
    next_conn_gen: AtomicU64,
}

impl RelayState {
    fn new(config: RelayConfig) -> Self {
        let max_tunnels = config.max_tunnels.max(1);
        let max_tcp = (max_tunnels.saturating_mul(2) + config.max_hosts.min(1024)).max(128);
        Self {
            config,
            hosts: Mutex::new(HashMap::new()),
            pending_tunnels: Mutex::new(HashMap::new()),
            udp_pairs: Mutex::new(HashMap::new()),
            rate_limit: Mutex::new(HashMap::new()),
            udp_rate_limit: Mutex::new(HashMap::new()),
            seen_nonces: Mutex::new(HashMap::new()),
            seen_punch_nonces: Mutex::new(HashMap::new()),
            per_ip_tcp: Mutex::new(HashMap::new()),
            active_tunnel_sem: Arc::new(Semaphore::new(max_tunnels)),
            tcp_conn_sem: Arc::new(Semaphore::new(max_tcp)),
            next_conn_gen: AtomicU64::new(1),
        }
    }

    fn try_acquire_per_ip_tcp(self: &Arc<Self>, ip: IpAddr) -> Option<PerIpTcpGuard> {
        let mut map = self.per_ip_tcp.lock().unwrap();
        let entry = map.entry(ip).or_insert(0);
        if *entry >= MAX_TCP_CONNS_PER_IP {
            return None;
        }
        *entry += 1;
        Some(PerIpTcpGuard {
            state: Arc::clone(self),
            ip,
        })
    }

    fn check_rate_map(
        map: &Mutex<HashMap<IpAddr, (Instant, u32)>>,
        ip: IpAddr,
        limit: u32,
    ) -> bool {
        let now = Instant::now();
        let mut rl = map.lock().unwrap();
        if rl.len() >= MAX_RATE_LIMIT_IPS && !rl.contains_key(&ip) {
            rl.retain(|_, (t, _)| now.duration_since(*t) < Duration::from_secs(60));
            if rl.len() >= MAX_RATE_LIMIT_IPS {
                // Evict oldest ~25% to stay strictly bounded under IP-flood DoS
                let drop_n = rl.len() / 4;
                let mut oldest: Vec<(IpAddr, Instant)> =
                    rl.iter().map(|(&k, &(t, _))| (k, t)).collect();
                oldest.sort_by_key(|(_, t)| *t);
                for (k, _) in oldest.into_iter().take(drop_n) {
                    rl.remove(&k);
                }
            }
        }
        let entry = rl.entry(ip).or_insert((now, 0));
        if now.duration_since(entry.0) >= Duration::from_secs(10) {
            *entry = (now, 1);
            return true;
        }
        entry.1 = entry.1.saturating_add(1);
        entry.1 <= limit
    }

    fn check_control_rate(&self, ip: IpAddr) -> bool {
        Self::check_rate_map(&self.rate_limit, ip, 60)
    }

    fn check_udp_control_rate(&self, ip: IpAddr) -> bool {
        Self::check_rate_map(&self.udp_rate_limit, ip, 60)
    }

    fn check_and_record_nonce(&self, tag: &[u8]) -> NonceCheckResult {
        Self::check_and_record_nonce_in(&self.seen_nonces, MAX_SEEN_NONCES, tag)
    }

    /// Separate replay table for connectionless UDP `PLPN` hole-punch requests so unauthenticated
    /// or bursty punch traffic can never starve authenticated `register_host`/`accept_tunnel` ops.
    fn check_and_record_punch_nonce(&self, tag: &[u8]) -> NonceCheckResult {
        Self::check_and_record_nonce_in(&self.seen_punch_nonces, MAX_SEEN_PUNCH_NONCES, tag)
    }

    fn check_and_record_nonce_in(
        map: &Mutex<HashMap<[u8; 16], Instant>>,
        max_entries: usize,
        tag: &[u8],
    ) -> NonceCheckResult {
        let mut h = Sha256::new();
        h.update(b"PRISMLINK-RELAY-NONCE");
        h.update(tag);
        let d = h.finalize();
        let mut key = [0u8; 16];
        key.copy_from_slice(&d[..16]);

        let now = Instant::now();
        let mut seen = map.lock().unwrap();
        if let Some(prev) = seen.get(&key)
            && now.duration_since(*prev) < NONCE_TTL
        {
            return NonceCheckResult::Replayed;
        }
        if seen.len() >= max_entries {
            seen.retain(|_, t| now.duration_since(*t) < NONCE_TTL);
            if seen.len() >= max_entries {
                // NEVER evict unexpired nonces (prevents replay attacks under nonce-flood; M-4).
                return NonceCheckResult::CapacityFull;
            }
        }
        seen.insert(key, now);
        NonceCheckResult::Accepted
    }

    fn has_relay_key(&self) -> bool {
        self.config
            .relay_key
            .as_deref()
            .is_some_and(|k| !k.is_empty())
    }

    fn verify_auth(&self, op: &str, scope: &str, ts: u64, sig_hex: Option<&str>) -> bool {
        let Some(key) = self.config.relay_key.as_deref() else {
            return true;
        };
        if key.is_empty() {
            return true;
        }
        let Some(sig) = sig_hex else {
            return false;
        };
        verify_relay_hmac(key, op, scope, ts, sig, unix_now_secs())
    }

    fn prune_stale(&self) {
        let now = Instant::now();
        self.hosts
            .lock()
            .unwrap()
            .retain(|_, h| now.duration_since(h.last_seen) < HOST_TTL);
        self.pending_tunnels
            .lock()
            .unwrap()
            .retain(|_, t| now.duration_since(t.created_at) < TUNNEL_WAIT_TIMEOUT);
        self.udp_pairs.lock().unwrap().retain(|_, p| {
            p.tcp_tunnel_active || now.duration_since(p.last_activity) < Duration::from_secs(120)
        });
        self.seen_nonces
            .lock()
            .unwrap()
            .retain(|_, t| now.duration_since(*t) < NONCE_TTL);
        self.seen_punch_nonces
            .lock()
            .unwrap()
            .retain(|_, t| now.duration_since(*t) < NONCE_TTL);
    }
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Deserialize)]
struct ControlRequest {
    op: String,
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
    ticket_id: u64,
    #[serde(default)]
    ts: u64,
    #[serde(default)]
    nonce_hex: String,
    #[serde(default)]
    pubkey_hex: String,
    #[serde(default)]
    ed25519_sig_hex: String,
    #[serde(default)]
    sig_hex: Option<String>,
}

#[derive(Debug, Serialize)]
struct LookupResponse {
    ok: bool,
    found: bool,
    host_id: String,
    host_name: String,
    platform_os: String,
    tcp_port: u16,
    udp_port: u16,
    local_addrs: Vec<String>,
    public_udp_addr: Option<String>,
    relay_tunnel_available: bool,
}

pub struct RunningRelayServer {
    pub tcp_addr: SocketAddr,
    pub udp_addr: SocketAddr,
    shutdown_tx: watch::Sender<bool>,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl RunningRelayServer {
    pub fn stop(self) {
        let _ = self.shutdown_tx.send(true);
        for t in self.tasks {
            t.abort();
        }
    }
}

/// Start both TCP rendezvous/tunnel and UDP STUN/hole-punch/relay listeners on `config.bind_addr`.
pub async fn start_relay_server(config: RelayConfig) -> std::io::Result<RunningRelayServer> {
    let tcp_listener = TcpListener::bind(config.bind_addr).await?;
    let tcp_addr = tcp_listener.local_addr()?;
    // Bind UDP on the exact same port as TCP (even when port == 0 ephemeral in tests!)
    // with enlarged 4-8 MiB buffers per AGENTS.md §2.1.
    let udp_bind = SocketAddr::new(tcp_addr.ip(), tcp_addr.port());
    let (udp_sock, _buf_report) = bind_tuned_udp_socket(udp_bind, RECOMMENDED_UDP_BUF_BYTES)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let udp_sock = Arc::new(udp_sock);
    let udp_addr = udp_sock.local_addr()?;

    let state = Arc::new(RelayState::new(config));
    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let auth_enabled = state.has_relay_key();
    info!(
        %tcp_addr,
        %udp_addr,
        auth_enabled,
        "PrismLink zero-knowledge relay server listening"
    );
    if !auth_enabled && !tcp_addr.ip().is_loopback() {
        warn!(
            %tcp_addr,
            "Relay bound to non-loopback address without --relay-key; configure a shared relay key for public deployments"
        );
    }

    let udp_task = {
        let st = state.clone();
        let sock = udp_sock.clone();
        let mut rx = shutdown_rx.clone();
        tokio::spawn(async move {
            let mut buf = vec![0u8; 2048];
            loop {
                tokio::select! {
                    _ = rx.changed() => break,
                    res = sock.recv_from(&mut buf) => {
                        let Ok((n, from)) = res else { continue };
                        handle_udp_packet(&st, &sock, &buf[..n], from).await;
                    }
                }
            }
        })
    };

    let tcp_task = {
        let st = state.clone();
        let mut rx = shutdown_rx.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = rx.changed() => break,
                    res = tcp_listener.accept() => {
                        let Ok((stream, peer)) = res else { continue };
                        let Ok(conn_permit) = st.tcp_conn_sem.clone().try_acquire_owned() else {
                            drop(stream);
                            continue;
                        };
                        let Some(per_ip_guard) = st.try_acquire_per_ip_tcp(peer.ip()) else {
                            warn!(%peer, "relay per-IP concurrent TCP connection limit exceeded");
                            drop(conn_permit);
                            drop(stream);
                            continue;
                        };
                        if !st.check_control_rate(peer.ip()) {
                            warn!(%peer, "relay control rate limit exceeded");
                            drop(per_ip_guard);
                            drop(conn_permit);
                            drop(stream);
                            continue;
                        }
                        let _ = stream.set_nodelay(true);
                        let st_c = st.clone();
                        tokio::spawn(async move {
                            handle_tcp_connection(st_c, stream, peer, conn_permit, per_ip_guard)
                                .await;
                        });
                    }
                }
            }
        })
    };

    let prune_task = {
        let st = state.clone();
        let mut rx = shutdown_rx;
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(15));
            loop {
                tokio::select! {
                    _ = rx.changed() => break,
                    _ = tick.tick() => st.prune_stale(),
                }
            }
        })
    };

    Ok(RunningRelayServer {
        tcp_addr,
        udp_addr,
        shutdown_tx,
        tasks: vec![udp_task, tcp_task, prune_task],
    })
}

async fn handle_udp_packet(state: &RelayState, sock: &UdpSocket, pkt: &[u8], from: SocketAddr) {
    if pkt.len() < 4 {
        return;
    }
    let magic: [u8; 4] = [pkt[0], pkt[1], pkt[2], pkt[3]];
    match &magic {
        MAGIC_STUN_REQ if pkt.len() >= 12 => {
            if !state.check_udp_control_rate(from.ip()) {
                return;
            }
            // `PLST` + u64 nonce -> `PLSR` + u64 nonce + encoded SocketAddr
            let mut resp = Vec::with_capacity(32);
            resp.extend_from_slice(MAGIC_STUN_RESP);
            resp.extend_from_slice(&pkt[4..12]);
            encode_udp_addr(from, &mut resp);
            let _ = sock.send_to(&resp, from).await;
        }
        MAGIC_REG_REQ if pkt.len() >= 132 => {
            if !state.check_udp_control_rate(from.ip()) {
                return;
            }
            // `PLRG` (4) + host_id (16) + ts (8) + nonce (8) + pubkey (32) + ed25519_sig (64) + optional hmac_hex (64)
            let mut hid_bytes = [0u8; 16];
            hid_bytes.copy_from_slice(&pkt[4..20]);
            let node_id = NodeId::from_bytes(hid_bytes);
            let host_id = node_id.to_string();
            let ts = u64::from_be_bytes(pkt[20..28].try_into().unwrap());
            let nonce = u64::from_be_bytes(pkt[28..36].try_into().unwrap());
            let mut pk = [0u8; 32];
            pk.copy_from_slice(&pkt[36..68]);
            let mut ed_sig = [0u8; 64];
            ed_sig.copy_from_slice(&pkt[68..132]);

            if unix_now_secs().abs_diff(ts) > 300 || NodeId::from_ed25519_pubkey(&pk) != node_id {
                debug!(%from, %host_id, "rejected PLRG with stale timestamp or mismatched Ed25519 NodeId");
                return;
            }
            let msg = relay_udp_register_signing_bytes(&node_id, ts, nonce);
            if IdentityKeypair::verify(&pk, &msg, &ed_sig).is_err() {
                debug!(%from, %host_id, "rejected PLRG with invalid Ed25519 signature");
                return;
            }
            let sig = if pkt.len() >= 196 {
                std::str::from_utf8(&pkt[132..196]).ok()
            } else {
                None
            };
            let scope = format!("{host_id}:{nonce:016x}");
            if !state.verify_auth("udp_register", &scope, ts, sig) {
                debug!(%from, %host_id, "rejected unauthenticated UDP relay registration");
                return;
            }
            if state.check_and_record_nonce(&msg) != NonceCheckResult::Accepted {
                debug!(%from, %host_id, "rejected replayed or rate-limited PLRG packet");
                return;
            }
            {
                let mut hosts = state.hosts.lock().unwrap();
                let is_existing = hosts.contains_key(&host_id);
                let per_ip_ok = is_existing
                    || state.has_relay_key()
                    || hosts
                        .values()
                        .filter(|h| {
                            h.registered_ip == from.ip()
                                || h.public_udp_addr.is_some_and(|a| a.ip() == from.ip())
                        })
                        .count()
                        < MAX_OPEN_RELAY_HOSTS_PER_IP;
                if per_ip_ok && (hosts.len() < state.config.max_hosts || is_existing) {
                    let entry = hosts
                        .entry(host_id.clone())
                        .or_insert_with(|| RegisteredHost {
                            host_id: host_id.clone(),
                            host_node_id: node_id,
                            pubkey: pk,
                            host_name: String::new(),
                            platform_os: String::new(),
                            tcp_port: 48989,
                            udp_port: 48990,
                            local_addrs: Vec::new(),
                            public_udp_addr: Some(from),
                            registered_ip: from.ip(),
                            last_seen: Instant::now(),
                            conn_gen: 0,
                            control_tx: None,
                        });
                    entry.pubkey = pk;
                    entry.host_node_id = node_id;
                    entry.public_udp_addr = Some(from);
                    entry.registered_ip = from.ip();
                    entry.last_seen = Instant::now();
                }
            }
            let mut ack = Vec::with_capacity(32);
            ack.extend_from_slice(MAGIC_REG_ACK);
            ack.extend_from_slice(&nonce.to_be_bytes());
            encode_udp_addr(from, &mut ack);
            let _ = sock.send_to(&ack, from).await;
        }
        MAGIC_PUNCH_REQ if pkt.len() >= 36 => {
            if !state.check_udp_control_rate(from.ip()) {
                return;
            }
            // `PLPN` (4) + target_host_id (16) + ts (8) + nonce (8) + optional sig_hex (64)
            let mut hid_bytes = [0u8; 16];
            hid_bytes.copy_from_slice(&pkt[4..20]);
            let host_id = NodeId::from_bytes(hid_bytes).to_string();
            let ts = u64::from_be_bytes(pkt[20..28].try_into().unwrap());
            let nonce = u64::from_be_bytes(pkt[28..36].try_into().unwrap());
            if unix_now_secs().abs_diff(ts) > 300 {
                return;
            }
            let sig = if pkt.len() >= 100 {
                std::str::from_utf8(&pkt[36..100]).ok()
            } else {
                None
            };
            let scope = format!("{host_id}:{nonce:016x}");
            if !state.verify_auth("udp_punch", &scope, ts, sig) {
                return;
            }
            // Verify target host exists BEFORE recording punch nonce so spoofed/unknown host_ids
            // cannot consume replay table capacity (H-2).
            let target_udp = state
                .hosts
                .lock()
                .unwrap()
                .get(&host_id)
                .and_then(|h| h.public_udp_addr)
                .filter(|addr| {
                    addr.port() != 0
                        && !addr.ip().is_multicast()
                        && !addr.ip().is_unspecified()
                        && (!addr.ip().is_loopback() || from.ip().is_loopback())
                });
            let Some(host_udp) = target_udp else {
                return;
            };
            if state.check_and_record_punch_nonce(&pkt[..36]) != NonceCheckResult::Accepted {
                return;
            }
            // Tell Host where Client is, and tell Client where Host is -> simultaneous NAT punch!
            let host_hint_nonce = rand::rngs::OsRng.next_u64();
            let mut to_host = Vec::with_capacity(32);
            to_host.extend_from_slice(MAGIC_PUNCH_HINT);
            to_host.extend_from_slice(&host_hint_nonce.to_be_bytes());
            encode_udp_addr(from, &mut to_host);
            let _ = sock.send_to(&to_host, host_udp).await;

            let mut to_client = Vec::with_capacity(32);
            to_client.extend_from_slice(MAGIC_PUNCH_HINT);
            to_client.extend_from_slice(&nonce.to_be_bytes());
            encode_udp_addr(host_udp, &mut to_client);
            let _ = sock.send_to(&to_client, from).await;
        }
        MAGIC_RELAY_RESPONSE => {
            if !state.check_udp_control_rate(from.ip()) {
                return;
            }
            let Some((ticket_id, dir_h2c, tok, challenge_nonce)) = decode_relay_response(pkt)
            else {
                return;
            };
            let mut pairs = state.udp_pairs.lock().unwrap();
            let Some(pair) = pairs.get_mut(&ticket_id) else {
                return;
            };
            let expected_tok = if dir_h2c {
                &pair.host_udp_token
            } else {
                &pair.client_udp_token
            };
            if !constant_time_eq(tok, expected_tok) {
                return;
            }
            let pending_slot = if dir_h2c {
                &mut pair.pending_host
            } else {
                &mut pair.pending_client
            };
            let Some(pending) = pending_slot.as_ref() else {
                return;
            };
            if pending.candidate_addr == from
                && pending.issued_at.elapsed() <= Duration::from_secs(5)
                && constant_time_eq(challenge_nonce, &pending.challenge_nonce)
            {
                if dir_h2c {
                    pair.host_addr = Some(from);
                } else {
                    pair.client_addr = Some(from);
                }
                pair.last_activity = Instant::now();
                *pending_slot = None;
                debug!(ticket_id, dir_h2c, %from, "validated UDP relay peer endpoint");
            }
        }
        MAGIC_RELAY_UDP
            if pkt.len() >= RELAY_UDP_HEADER_LEN
                && pkt.len() <= MAX_RELAY_UDP_DATAGRAM + RELAY_UDP_HEADER_LEN =>
        {
            let Some((ticket_id, dir_h2c, tok, _inner)) = unwrap_relay_udp_packet(pkt) else {
                return;
            };
            enum RelayUdpAction {
                Forward(SocketAddr),
                Challenge([u8; 29]),
                Drop,
            }
            let action = {
                let mut pairs = state.udp_pairs.lock().unwrap();
                let Some(pair) = pairs.get_mut(&ticket_id) else {
                    drop(pairs);
                    let _ = state.check_udp_control_rate(from.ip());
                    return;
                };
                let expected_tok = if dir_h2c {
                    &pair.host_udp_token
                } else {
                    &pair.client_udp_token
                };
                if !constant_time_eq(tok, expected_tok) {
                    RelayUdpAction::Drop
                } else {
                    let bound = if dir_h2c {
                        pair.host_addr
                    } else {
                        pair.client_addr
                    };
                    if bound == Some(from) {
                        pair.last_activity = Instant::now();
                        let dest = if dir_h2c {
                            pair.client_addr
                        } else {
                            pair.host_addr
                        };
                        match dest {
                            Some(d) => RelayUdpAction::Forward(d),
                            None => RelayUdpAction::Drop,
                        }
                    } else {
                        // Unknown or migrated source address: require 1-RTT PLCH/PLCR verification
                        let now = Instant::now();
                        let last_ch = if dir_h2c {
                            &mut pair.last_challenge_host
                        } else {
                            &mut pair.last_challenge_client
                        };
                        if last_ch
                            .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(100))
                        {
                            *last_ch = Some(now);
                            let mut nonce = [0u8; 16];
                            rand::rngs::OsRng.fill_bytes(&mut nonce);
                            let pend = PendingUdpEndpoint {
                                candidate_addr: from,
                                challenge_nonce: nonce,
                                issued_at: now,
                            };
                            if dir_h2c {
                                pair.pending_host = Some(pend);
                            } else {
                                pair.pending_client = Some(pend);
                            }
                            RelayUdpAction::Challenge(encode_relay_challenge(
                                ticket_id, dir_h2c, &nonce,
                            ))
                        } else {
                            RelayUdpAction::Drop
                        }
                    }
                }
            };
            match action {
                RelayUdpAction::Forward(dest) if pkt.len() > RELAY_UDP_HEADER_LEN => {
                    // Scrub sender's directional UDP token before forwarding to peer (C-2)
                    let mut fwd = [0u8; MAX_RELAY_UDP_DATAGRAM + RELAY_UDP_HEADER_LEN];
                    fwd[..pkt.len()].copy_from_slice(pkt);
                    fwd[13..RELAY_UDP_HEADER_LEN].fill(0);
                    let _ = sock.send_to(&fwd[..pkt.len()], dest).await;
                }
                RelayUdpAction::Challenge(ch) if state.check_udp_control_rate(from.ip()) => {
                    let _ = sock.send_to(&ch, from).await;
                }
                _ => {}
            }
        }
        _ => {}
    }
}

async fn write_all_timeout<W: AsyncWriteExt + Unpin>(
    writer: &mut W,
    data: &[u8],
) -> std::io::Result<()> {
    tokio::time::timeout(CONTROL_WRITE_TIMEOUT, writer.write_all(data))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "relay write timed out"))?
}

async fn handle_tcp_connection(
    state: Arc<RelayState>,
    mut stream: TcpStream,
    peer: SocketAddr,
    conn_permit: tokio::sync::OwnedSemaphorePermit,
    per_ip_guard: PerIpTcpGuard,
) {
    let Ok(Ok(line)) = tokio::time::timeout(
        Duration::from_secs(5),
        read_line_unbuffered(&mut stream, MAX_CONTROL_LINE_BYTES),
    )
    .await
    else {
        return;
    };
    if line.is_empty() || line.len() > MAX_CONTROL_LINE_BYTES {
        return;
    }

    let Ok(req) = serde_json::from_str::<ControlRequest>(line.trim()) else {
        let _ = stream
            .write_all(b"{\"ok\":false,\"error\":\"malformed_json\"}\n")
            .await;
        return;
    };

    if unix_now_secs().abs_diff(req.ts) > 300 || req.nonce_hex.trim().len() < 8 {
        let _ = stream
            .write_all(b"{\"ok\":false,\"error\":\"unauthorized\"}\n")
            .await;
        return;
    }

    match req.op.as_str() {
        "register_host" => {
            if req.host_id.trim().is_empty() || req.local_addrs.len() > 8 {
                let _ = stream
                    .write_all(b"{\"ok\":false,\"error\":\"invalid_host_id\"}\n")
                    .await;
                return;
            }
            let Ok(parsed_hid) = NodeId::from_str(req.host_id.trim()) else {
                let _ = stream
                    .write_all(b"{\"ok\":false,\"error\":\"invalid_host_id\"}\n")
                    .await;
                return;
            };
            let canonical_host_id = parsed_hid.to_string();
            let Some(pk) = decode_hex::<32>(&req.pubkey_hex) else {
                let _ = stream
                    .write_all(b"{\"ok\":false,\"error\":\"missing_ed25519_pubkey\"}\n")
                    .await;
                return;
            };
            let Some(ed_sig) = decode_hex::<64>(&req.ed25519_sig_hex) else {
                let _ = stream
                    .write_all(b"{\"ok\":false,\"error\":\"missing_ed25519_signature\"}\n")
                    .await;
                return;
            };
            if NodeId::from_ed25519_pubkey(&pk) != parsed_hid {
                let _ = stream
                    .write_all(b"{\"ok\":false,\"error\":\"ed25519_identity_mismatch\"}\n")
                    .await;
                return;
            }
            let digest = relay_register_canonical_digest(
                &canonical_host_id,
                &req.host_name,
                &req.platform_os,
                req.tcp_port,
                req.udp_port,
                &req.local_addrs,
                req.public_udp_addr.as_deref(),
                req.ts,
                &req.nonce_hex,
            );
            if IdentityKeypair::verify(&pk, &digest, &ed_sig).is_err() {
                let _ = stream
                    .write_all(b"{\"ok\":false,\"error\":\"ed25519_signature_invalid\"}\n")
                    .await;
                return;
            }
            let hmac_scope = format!(
                "{}:{}:{}",
                canonical_host_id,
                req.nonce_hex,
                encode_hex(&digest)
            );
            if !state.verify_auth("register_host", &hmac_scope, req.ts, req.sig_hex.as_deref()) {
                let _ = stream
                    .write_all(b"{\"ok\":false,\"error\":\"unauthorized\"}\n")
                    .await;
                return;
            }
            match state.check_and_record_nonce(&digest) {
                NonceCheckResult::Accepted => {}
                NonceCheckResult::Replayed => {
                    let _ = stream
                        .write_all(b"{\"ok\":false,\"error\":\"replayed_request\"}\n")
                        .await;
                    return;
                }
                NonceCheckResult::CapacityFull => {
                    let _ = stream
                        .write_all(b"{\"ok\":false,\"error\":\"rate_limited\"}\n")
                        .await;
                    return;
                }
            }

            let (tx, mut rx) = mpsc::channel::<String>(32);
            let conn_gen = state.next_conn_gen.fetch_add(1, Ordering::Relaxed);
            // Never accept arbitrary self-reported third-party IPs as UDP punch targets (M-4):
            // only accept self-reported `public_udp_addr` if its IP matches the observed TCP peer IP
            // and is non-zero, non-multicast, non-unspecified. Authenticated `PLRG` UDP addr is preferred.
            let validated_pub_udp = req
                .public_udp_addr
                .as_deref()
                .and_then(|s| s.parse::<SocketAddr>().ok())
                .filter(|addr| {
                    addr.port() != 0
                        && addr.ip() == peer.ip()
                        && !addr.ip().is_multicast()
                        && !addr.ip().is_unspecified()
                });
            let registry_err: Option<&'static str> = {
                let mut hosts = state.hosts.lock().unwrap();
                let is_existing = hosts.contains_key(&canonical_host_id);
                let per_ip_ok = is_existing
                    || state.has_relay_key()
                    || hosts
                        .values()
                        .filter(|h| {
                            h.registered_ip == peer.ip()
                                || h.public_udp_addr.is_some_and(|a| a.ip() == peer.ip())
                        })
                        .count()
                        < MAX_OPEN_RELAY_HOSTS_PER_IP;
                if !per_ip_ok {
                    Some("rate_limited")
                } else if hosts.len() >= state.config.max_hosts && !is_existing {
                    Some("host_registry_full")
                } else {
                    let prev_udp = hosts
                        .get(&canonical_host_id)
                        .and_then(|h| h.public_udp_addr);
                    hosts.insert(
                        canonical_host_id.clone(),
                        RegisteredHost {
                            host_id: canonical_host_id.clone(),
                            host_node_id: parsed_hid,
                            pubkey: pk,
                            host_name: req.host_name.chars().take(96).collect(),
                            platform_os: req.platform_os.chars().take(32).collect(),
                            tcp_port: req.tcp_port,
                            udp_port: req.udp_port,
                            local_addrs: req.local_addrs.into_iter().take(8).collect(),
                            public_udp_addr: prev_udp.or(validated_pub_udp),
                            registered_ip: peer.ip(),
                            last_seen: Instant::now(),
                            conn_gen,
                            control_tx: Some(tx),
                        },
                    );
                    None
                }
            };
            if let Some(err_code) = registry_err {
                let msg = format!("{{\"ok\":false,\"error\":\"{err_code}\"}}\n");
                let _ = write_all_timeout(&mut stream, msg.as_bytes()).await;
                return;
            }
            let (read_half, mut write_half) = stream.into_split();
            let ack = serde_json::json!({
                "ok": true,
                "op": "registered",
                "observed_ip": peer.ip().to_string(),
            })
            .to_string();
            if write_all_timeout(&mut write_half, format!("{ack}\n").as_bytes())
                .await
                .is_err()
            {
                let mut hosts = state.hosts.lock().unwrap();
                if let Some(h) = hosts.get_mut(&canonical_host_id)
                    && h.conn_gen == conn_gen
                {
                    h.control_tx = None;
                }
                return;
            }
            let host_id = canonical_host_id;
            let mut line_reader = LineReader::new(read_half, MAX_KEEPALIVE_LINE_BYTES);
            let mut idle_deadline = tokio::time::Instant::now() + Duration::from_secs(45);
            loop {
                tokio::select! {
                    Some(msg) = rx.recv() => {
                        if write_all_timeout(&mut write_half, format!("{msg}\n").as_bytes())
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                    read_res = tokio::time::timeout_at(idle_deadline, line_reader.next_line()) => {
                        match read_res {
                            Ok(Ok(line)) if !line.is_empty() && line.len() <= MAX_KEEPALIVE_LINE_BYTES => {
                                idle_deadline = tokio::time::Instant::now() + Duration::from_secs(45);
                                if let Some(h) = state.hosts.lock().unwrap().get_mut(&host_id)
                                    && h.conn_gen == conn_gen
                                {
                                    h.last_seen = Instant::now();
                                }
                            }
                            _ => break,
                        }
                    }
                }
            }
            if let Some(h) = state.hosts.lock().unwrap().get_mut(&host_id)
                && h.conn_gen == conn_gen
            {
                h.control_tx = None;
            }
        }
        "lookup_host" => {
            let scope = format!("{}:{}", req.host_id, req.nonce_hex);
            if !state.verify_auth("lookup_host", &scope, req.ts, req.sig_hex.as_deref()) {
                let _ =
                    write_all_timeout(&mut stream, b"{\"ok\":false,\"error\":\"unauthorized\"}\n")
                        .await;
                return;
            }
            // Only record replay nonces for read-only lookups when relay_key HMAC auth is enabled;
            // on open relays, unauthenticated lookup traffic must never fill the global `seen_nonces` table.
            if state.has_relay_key() {
                let nonce_tag = format!("lookup:{}:{}:{}", req.host_id, req.ts, req.nonce_hex);
                match state.check_and_record_nonce(nonce_tag.as_bytes()) {
                    NonceCheckResult::Accepted => {}
                    NonceCheckResult::Replayed => {
                        let _ = write_all_timeout(
                            &mut stream,
                            b"{\"ok\":false,\"error\":\"replayed_request\"}\n",
                        )
                        .await;
                        return;
                    }
                    NonceCheckResult::CapacityFull => {
                        let _ = write_all_timeout(
                            &mut stream,
                            b"{\"ok\":false,\"error\":\"rate_limited\"}\n",
                        )
                        .await;
                        return;
                    }
                }
            }
            let canonical_lookup = NodeId::from_str(req.host_id.trim())
                .map(|id| id.to_string())
                .unwrap_or_else(|_| req.host_id.clone());
            let found = state.hosts.lock().unwrap().get(&canonical_lookup).cloned();
            let resp = match found {
                Some(h) => LookupResponse {
                    ok: true,
                    found: true,
                    host_id: h.host_id,
                    host_name: h.host_name,
                    platform_os: h.platform_os,
                    tcp_port: h.tcp_port,
                    udp_port: h.udp_port,
                    local_addrs: h.local_addrs,
                    public_udp_addr: h.public_udp_addr.map(|a| a.to_string()),
                    relay_tunnel_available: h.control_tx.is_some(),
                },
                None => LookupResponse {
                    ok: true,
                    found: false,
                    host_id: canonical_lookup,
                    host_name: String::new(),
                    platform_os: String::new(),
                    tcp_port: 0,
                    udp_port: 0,
                    local_addrs: Vec::new(),
                    public_udp_addr: None,
                    relay_tunnel_available: false,
                },
            };
            if let Ok(json) = serde_json::to_string(&resp) {
                let _ = stream.write_all(format!("{json}\n").as_bytes()).await;
            }
        }
        "open_tunnel" => {
            let scope = format!("{}:{}", req.host_id, req.nonce_hex);
            if !state.verify_auth("open_tunnel", &scope, req.ts, req.sig_hex.as_deref()) {
                let _ =
                    write_all_timeout(&mut stream, b"{\"ok\":false,\"error\":\"unauthorized\"}\n")
                        .await;
                return;
            }
            // Verify target host is online BEFORE recording the nonce so probes for nonexistent
            // host IDs cannot exhaust the global `seen_nonces` table on an open relay.
            let canonical_open = NodeId::from_str(req.host_id.trim())
                .map(|id| id.to_string())
                .unwrap_or_else(|_| req.host_id.clone());
            let host_info = state
                .hosts
                .lock()
                .unwrap()
                .get(&canonical_open)
                .and_then(|h| {
                    h.control_tx
                        .clone()
                        .map(|tx| (tx, h.host_node_id, h.pubkey))
                });
            let Some((host_tx, target_host_node_id, target_host_pubkey)) = host_info else {
                let _ =
                    write_all_timeout(&mut stream, b"{\"ok\":false,\"error\":\"host_offline\"}\n")
                        .await;
                return;
            };
            let nonce_tag = format!("open:{}:{}:{}", req.host_id, req.ts, req.nonce_hex);
            match state.check_and_record_nonce(nonce_tag.as_bytes()) {
                NonceCheckResult::Accepted => {}
                NonceCheckResult::Replayed => {
                    let _ = write_all_timeout(
                        &mut stream,
                        b"{\"ok\":false,\"error\":\"replayed_request\"}\n",
                    )
                    .await;
                    return;
                }
                NonceCheckResult::CapacityFull => {
                    let _ = write_all_timeout(
                        &mut stream,
                        b"{\"ok\":false,\"error\":\"rate_limited\"}\n",
                    )
                    .await;
                    return;
                }
            }
            let Ok(tunnel_permit) = state.active_tunnel_sem.clone().try_acquire_owned() else {
                let _ = write_all_timeout(
                    &mut stream,
                    b"{\"ok\":false,\"error\":\"relay_capacity_reached\"}\n",
                )
                .await;
                return;
            };
            if state.pending_tunnels.lock().unwrap().len() >= state.config.max_tunnels {
                let _ = write_all_timeout(
                    &mut stream,
                    b"{\"ok\":false,\"error\":\"relay_capacity_reached\"}\n",
                )
                .await;
                return;
            }
            let ticket_id = rand::rngs::OsRng.next_u64() | 1;
            let mut client_udp_token = [0u8; 16];
            let mut host_udp_token = [0u8; 16];
            rand::rngs::OsRng.fill_bytes(&mut client_udp_token);
            rand::rngs::OsRng.fill_bytes(&mut host_udp_token);

            let (host_stream_tx, host_stream_rx) = oneshot::channel::<AcceptedHostTunnel>();
            state.pending_tunnels.lock().unwrap().insert(
                ticket_id,
                PendingTcpTunnel {
                    expected_host_id: target_host_node_id,
                    expected_host_pubkey: target_host_pubkey,
                    host_stream_tx: Some(host_stream_tx),
                    created_at: Instant::now(),
                },
            );
            state.udp_pairs.lock().unwrap().insert(
                ticket_id,
                UdpRelayPair {
                    client_udp_token,
                    host_udp_token,
                    client_addr: None,
                    host_addr: None,
                    pending_client: None,
                    pending_host: None,
                    last_challenge_client: None,
                    last_challenge_host: None,
                    last_activity: Instant::now(),
                    tcp_tunnel_active: false,
                },
            );
            let _udp_pair_guard = UdpPairGuard {
                state: Arc::clone(&state),
                ticket_id,
            };
            let invite = serde_json::json!({
                "op": "incoming_tunnel",
                "ticket_id": ticket_id,
                "host_udp_token": encode_hex(&host_udp_token),
                "client_ip": peer.ip().to_string(),
            })
            .to_string();
            if host_tx.try_send(invite).is_err() {
                state.pending_tunnels.lock().unwrap().remove(&ticket_id);
                state.udp_pairs.lock().unwrap().remove(&ticket_id);
                let _ = write_all_timeout(
                    &mut stream,
                    b"{\"ok\":false,\"error\":\"host_control_closed\"}\n",
                )
                .await;
                return;
            }

            let Ok(Ok(accepted)) = tokio::time::timeout(TUNNEL_WAIT_TIMEOUT, host_stream_rx).await
            else {
                state.pending_tunnels.lock().unwrap().remove(&ticket_id);
                state.udp_pairs.lock().unwrap().remove(&ticket_id);
                let _ = write_all_timeout(
                    &mut stream,
                    b"{\"ok\":false,\"error\":\"host_accept_timeout\"}\n",
                )
                .await;
                return;
            };
            let AcceptedHostTunnel {
                stream: mut host_stream,
                _conn_permit: _host_conn_permit,
                _ip_guard: _host_ip_guard,
            } = accepted;

            let client_ready = serde_json::json!({
                "ok": true,
                "op": "tunnel_ready",
                "ticket_id": ticket_id,
                "udp_token": encode_hex(&client_udp_token),
            })
            .to_string();
            let host_ready = serde_json::json!({
                "ok": true,
                "op": "tunnel_ready",
                "ticket_id": ticket_id,
            })
            .to_string();
            if write_all_timeout(&mut stream, format!("{client_ready}\n").as_bytes())
                .await
                .is_err()
            {
                state.udp_pairs.lock().unwrap().remove(&ticket_id);
                return;
            }
            if write_all_timeout(&mut host_stream, format!("{host_ready}\n").as_bytes())
                .await
                .is_err()
            {
                state.udp_pairs.lock().unwrap().remove(&ticket_id);
                return;
            }
            // Hold both client & host connection permits, `tunnel_permit`, and `udp_pairs[ticket_id]`
            // across the entire live TCP tunnel lifetime so neither side leaks accounting.
            if let Some(pair) = state.udp_pairs.lock().unwrap().get_mut(&ticket_id) {
                pair.tcp_tunnel_active = true;
                pair.last_activity = Instant::now();
            }
            let _hold_permit = tunnel_permit;
            let _hold_client_conn = conn_permit;
            let _hold_client_ip = per_ip_guard;
            let _ = tokio::io::copy_bidirectional(&mut stream, &mut host_stream).await;
            drop(_udp_pair_guard);
        }
        "accept_tunnel" => {
            let scope = format!("{}:{}", req.ticket_id, req.nonce_hex);
            if !state.verify_auth("accept_tunnel", &scope, req.ts, req.sig_hex.as_deref()) {
                let _ = stream
                    .write_all(b"{\"ok\":false,\"error\":\"unauthorized\"}\n")
                    .await;
                return;
            }
            let Some(ed_sig) = decode_hex::<64>(&req.ed25519_sig_hex) else {
                let _ = stream
                    .write_all(b"{\"ok\":false,\"error\":\"missing_ed25519_signature\"}\n")
                    .await;
                return;
            };
            // Verify Host Ed25519 signature against the pending tunnel's registered Host pubkey
            // BEFORE consuming the pending entry or nonce so forged accept_tunnel cannot DoS it (M-4).
            let expected_identity = state
                .pending_tunnels
                .lock()
                .unwrap()
                .get(&req.ticket_id)
                .map(|p| (p.expected_host_id, p.expected_host_pubkey));
            let Some((expected_hid, expected_pk)) = expected_identity else {
                let _ = stream
                    .write_all(b"{\"ok\":false,\"error\":\"unknown_ticket\"}\n")
                    .await;
                return;
            };
            let accept_digest = relay_accept_tunnel_signing_bytes(
                &expected_hid,
                req.ticket_id,
                req.ts,
                &req.nonce_hex,
            );
            if IdentityKeypair::verify(&expected_pk, &accept_digest, &ed_sig).is_err() {
                let _ = stream
                    .write_all(b"{\"ok\":false,\"error\":\"ed25519_signature_invalid\"}\n")
                    .await;
                return;
            }
            let nonce_tag = format!("accept:{}:{}:{}", req.ticket_id, req.ts, req.nonce_hex);
            match state.check_and_record_nonce(nonce_tag.as_bytes()) {
                NonceCheckResult::Accepted => {}
                NonceCheckResult::Replayed => {
                    let _ = stream
                        .write_all(b"{\"ok\":false,\"error\":\"replayed_request\"}\n")
                        .await;
                    return;
                }
                NonceCheckResult::CapacityFull => {
                    let _ = stream
                        .write_all(b"{\"ok\":false,\"error\":\"rate_limited\"}\n")
                        .await;
                    return;
                }
            }
            let pending = state
                .pending_tunnels
                .lock()
                .unwrap()
                .remove(&req.ticket_id)
                .and_then(|mut p| p.host_stream_tx.take());
            if let Some(tx) = pending {
                let _ = tx.send(AcceptedHostTunnel {
                    stream,
                    _conn_permit: conn_permit,
                    _ip_guard: per_ip_guard,
                });
            }
        }
        _ => {
            let _ =
                write_all_timeout(&mut stream, b"{\"ok\":false,\"error\":\"unknown_op\"}\n").await;
        }
    }
}

#[allow(dead_code)]
fn _addr_roundtrip_check(a: SocketAddr) -> Option<SocketAddr> {
    let mut b = Vec::new();
    encode_udp_addr(a, &mut b);
    decode_udp_addr(&b).map(|(s, _)| s)
}

#[allow(dead_code)]
fn _ipv6_placeholder() -> Ipv6Addr {
    Ipv6Addr::LOCALHOST
}

#[cfg(test)]
mod tests {
    use super::*;
    use prismlink_net::relay_client::{
        RelayUdpTicket, compute_relay_hmac_hex, coordinate_udp_hole_punch, lookup_host_via_relay,
        open_client_relay_tunnel, register_host_udp_keepalive, stun_probe_public_udp,
        wrap_relay_udp_packet,
    };
    use prismlink_protocol::IdentityKeypair;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    #[tokio::test]
    async fn relay_enforces_hmac_auth_ed25519_ownership_and_zero_knowledge_tunnel() {
        let key = "super-secret-relay-key-2026".to_owned();
        let srv = start_relay_server(RelayConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            relay_key: Some(key.clone()),
            ..RelayConfig::default()
        })
        .await
        .unwrap();

        let host_kp = IdentityKeypair::generate();
        let host_id = host_kp.node_id();
        let host_id_str = host_id.to_string();

        // 1. Wrong relay key must be rejected!
        let bad_lookup = lookup_host_via_relay(srv.tcp_addr, Some("wrong-key"), &host_id_str).await;
        assert!(bad_lookup.is_err(), "wrong HMAC relay key must fail");

        // 2. STUN reflection returns client's reflexive loopback UDP addr
        let host_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let host_udp_local = host_udp.local_addr().unwrap();
        let reflected = stun_probe_public_udp(srv.udp_addr, &host_udp)
            .await
            .unwrap();
        assert_eq!(reflected, host_udp_local);

        // 3. Authenticated Ed25519+HMAC UDP keepalive registers Host's reflexive UDP endpoint
        register_host_udp_keepalive(srv.udp_addr, Some(&key), &host_kp, &host_udp)
            .await
            .unwrap();

        // 4. Forged host registration using a different keypair MUST be rejected!
        let attacker_kp = IdentityKeypair::generate();
        let bad_ts = unix_now_secs();
        let bad_nonce = "deadbeefcafebabe";
        let bad_dig = relay_register_canonical_digest(
            &host_id_str,
            "Evil-Host",
            "linux",
            48989,
            48990,
            &[],
            None,
            bad_ts,
            bad_nonce,
        );
        let bad_hmac = compute_relay_hmac_hex(
            &key,
            "register_host",
            &format!("{host_id_str}:{bad_nonce}:{}", encode_hex(&bad_dig)),
            bad_ts,
        );
        let mut forge_sock = TcpStream::connect(srv.tcp_addr).await.unwrap();
        let forge_json = serde_json::json!({
            "op": "register_host",
            "host_id": host_id_str,
            "host_name": "Evil-Host",
            "platform_os": "linux",
            "tcp_port": 48989,
            "udp_port": 48990,
            "local_addrs": [],
            "ts": bad_ts,
            "nonce_hex": bad_nonce,
            "pubkey_hex": encode_hex(&attacker_kp.public_key_bytes()),
            "ed25519_sig_hex": encode_hex(&attacker_kp.sign(&bad_dig)),
            "sig_hex": bad_hmac,
        })
        .to_string();
        forge_sock
            .write_all(format!("{forge_json}\n").as_bytes())
            .await
            .unwrap();
        let mut forge_ack = String::new();
        BufReader::new(forge_sock)
            .read_line(&mut forge_ack)
            .await
            .unwrap();
        assert!(
            forge_ack.contains("ed25519_identity_mismatch"),
            "spoofed Ed25519 registration must fail: {forge_ack}"
        );

        // 5. Legitimate Ed25519-signed Host registration succeeds (and replay must be rejected!)
        let mut host_ctrl = TcpStream::connect(srv.tcp_addr).await.unwrap();
        let ts = unix_now_secs();
        let nonce_hex = "0123456789abcdef";
        let local_addrs = vec!["192.168.1.55".to_owned()];
        let pub_s = host_udp_local.to_string();
        let dig = relay_register_canonical_digest(
            &host_id_str,
            "Lab-Workstation",
            "linux",
            48989,
            48990,
            &local_addrs,
            Some(&pub_s),
            ts,
            nonce_hex,
        );
        let sig = compute_relay_hmac_hex(
            &key,
            "register_host",
            &format!("{host_id_str}:{nonce_hex}:{}", encode_hex(&dig)),
            ts,
        );
        let reg_json = serde_json::json!({
            "op": "register_host",
            "host_id": host_id_str,
            "host_name": "Lab-Workstation",
            "platform_os": "linux",
            "tcp_port": 48989,
            "udp_port": 48990,
            "local_addrs": local_addrs,
            "public_udp_addr": pub_s,
            "ts": ts,
            "nonce_hex": nonce_hex,
            "pubkey_hex": encode_hex(&host_kp.public_key_bytes()),
            "ed25519_sig_hex": encode_hex(&host_kp.sign(&dig)),
            "sig_hex": sig,
        })
        .to_string();
        host_ctrl
            .write_all(format!("{reg_json}\n").as_bytes())
            .await
            .unwrap();
        let mut host_ctrl_reader = BufReader::new(host_ctrl);
        let mut ack_line = String::new();
        host_ctrl_reader.read_line(&mut ack_line).await.unwrap();
        assert!(ack_line.contains("\"registered\""), "got: {ack_line}");

        // Replay of the exact signed register_host payload must be blocked!
        let mut replay_sock = TcpStream::connect(srv.tcp_addr).await.unwrap();
        replay_sock
            .write_all(format!("{reg_json}\n").as_bytes())
            .await
            .unwrap();
        let mut replay_resp = String::new();
        BufReader::new(replay_sock)
            .read_line(&mut replay_resp)
            .await
            .unwrap();
        assert!(
            replay_resp.contains("replayed_request"),
            "replay must be rejected: {replay_resp}"
        );

        // 6. Authenticated lookup returns Host record + relay_tunnel_available=true
        let rec = lookup_host_via_relay(srv.tcp_addr, Some(&key), &host_id_str)
            .await
            .unwrap()
            .expect("host must be found");
        assert_eq!(rec.host_name, "Lab-Workstation");
        assert!(rec.relay_tunnel_available);
        assert_eq!(rec.public_udp_addr, Some(host_udp_local));

        // 7. UDP hole-punch coordination delivers symmetric punch hints to both Client and Host
        let client_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let client_udp_local = client_udp.local_addr().unwrap();
        let punched_host =
            coordinate_udp_hole_punch(srv.udp_addr, Some(&key), host_id, &client_udp)
                .await
                .unwrap();
        assert_eq!(punched_host, host_udp_local);
        let mut hbuf = [0u8; 64];
        let (hn, _) = tokio::time::timeout(Duration::from_secs(2), host_udp.recv_from(&mut hbuf))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&hbuf[..4], MAGIC_PUNCH_HINT);
        let (hinted_client, _) = decode_udp_addr(&hbuf[12..hn]).unwrap();
        assert_eq!(hinted_client, client_udp_local);

        // 8. Zero-knowledge TCP tunnel + directional UDP token + unauthenticated PLRY hijack rejection
        let relay_tcp = srv.tcp_addr;
        let key_h = key.clone();
        let host_kp_for_accept = host_kp.clone();
        let host_accept_task = tokio::spawn(async move {
            let mut invite_line = String::new();
            host_ctrl_reader.read_line(&mut invite_line).await.unwrap();
            let v: serde_json::Value = serde_json::from_str(invite_line.trim()).unwrap();
            assert_eq!(v["op"], "incoming_tunnel");
            let ticket_id = v["ticket_id"].as_u64().unwrap();
            let host_tok = decode_hex::<16>(v["host_udp_token"].as_str().unwrap()).unwrap();
            let mut data_s = TcpStream::connect(relay_tcp).await.unwrap();
            let ts2 = unix_now_secs();
            let nonce2 = "fedcba9876543210";
            let accept_dig = relay_accept_tunnel_signing_bytes(
                &host_kp_for_accept.node_id(),
                ticket_id,
                ts2,
                nonce2,
            );
            let ed_sig2 = encode_hex(&host_kp_for_accept.sign(&accept_dig));
            let sig2 = compute_relay_hmac_hex(
                &key_h,
                "accept_tunnel",
                &format!("{ticket_id}:{nonce2}"),
                ts2,
            );
            let acc = serde_json::json!({
                "op": "accept_tunnel",
                "ticket_id": ticket_id,
                "ts": ts2,
                "nonce_hex": nonce2,
                "ed25519_sig_hex": ed_sig2,
                "sig_hex": sig2,
            })
            .to_string();
            data_s
                .write_all(format!("{acc}\n").as_bytes())
                .await
                .unwrap();
            let mut r = BufReader::new(data_s);
            let mut ready = String::new();
            r.read_line(&mut ready).await.unwrap();
            assert!(ready.contains("tunnel_ready"));
            assert!(!ready.contains("udp_token"));
            let mut raw = r.into_inner();
            let mut ping = [0u8; 16];
            raw.read_exact(&mut ping).await.unwrap();
            assert_eq!(&ping, b"OPAQUE_TLS_BYTES");
            raw.write_all(b"OPAQUE_ACK_BYTES").await.unwrap();
            RelayUdpTicket {
                ticket_id,
                udp_token: host_tok,
            }
        });

        let (mut client_tunnel, client_ticket) =
            open_client_relay_tunnel(srv.tcp_addr, Some(&key), &host_id_str)
                .await
                .unwrap();
        assert_ne!(client_ticket.ticket_id, 0);
        client_tunnel.write_all(b"OPAQUE_TLS_BYTES").await.unwrap();
        let mut ack = [0u8; 16];
        client_tunnel.read_exact(&mut ack).await.unwrap();
        assert_eq!(&ack, b"OPAQUE_ACK_BYTES");

        let host_ticket = host_accept_task.await.unwrap();
        assert_ne!(host_ticket.udp_token, client_ticket.udp_token);

        // Attacker with ticket_id but wrong udp_token must NOT receive PLCH or bind UDP address!
        let attacker_udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let forged_plry = wrap_relay_udp_packet(
            RelayUdpTicket {
                ticket_id: client_ticket.ticket_id,
                udp_token: [0x99u8; 16],
            },
            false,
            b"HIJACK",
        );
        attacker_udp
            .send_to(&forged_plry, srv.udp_addr)
            .await
            .unwrap();
        let mut abuf = [0u8; 128];
        assert!(
            tokio::time::timeout(Duration::from_millis(80), attacker_udp.recv_from(&mut abuf))
                .await
                .is_err(),
            "wrong directional udp_token must be silently dropped"
        );

        // Valid 1-RTT UDP binding + forwarding succeeds cleanly and zeroes token on wire!
        prismlink_net::prime_relay_udp_binding(&client_udp, srv.udp_addr, client_ticket, false)
            .await
            .unwrap();
        prismlink_net::prime_relay_udp_binding(&host_udp, srv.udp_addr, host_ticket, true)
            .await
            .unwrap();
        let h2c = wrap_relay_udp_packet(host_ticket, true, b"ENCRYPTED_SHARD");
        host_udp.send_to(&h2c, srv.udp_addr).await.unwrap();
        let mut cbuf = [0u8; 256];
        let (cn, _) = tokio::time::timeout(Duration::from_secs(1), client_udp.recv_from(&mut cbuf))
            .await
            .unwrap()
            .unwrap();
        let (rx_tid, rx_dir, rx_tok, rx_inner) = unwrap_relay_udp_packet(&cbuf[..cn]).unwrap();
        assert_eq!(rx_tid, client_ticket.ticket_id);
        assert!(rx_dir);
        assert_eq!(rx_tok, &[0u8; 16], "relay must scrub sender udp_token");
        assert_eq!(rx_inner, b"ENCRYPTED_SHARD");

        srv.stop();
    }

    #[test]
    fn relay_nonce_table_refuses_evicting_unexpired_nonces_and_caps_per_ip_tcp() {
        let state = Arc::new(RelayState::new(RelayConfig::default()));
        let first_tag = b"first-unexpired-nonce";
        assert_eq!(
            state.check_and_record_nonce(first_tag),
            NonceCheckResult::Accepted
        );
        assert_eq!(
            state.check_and_record_nonce(first_tag),
            NonceCheckResult::Replayed
        );
        // Fill table to capacity with unexpired entries
        {
            let mut seen = state.seen_nonces.lock().unwrap();
            let now = Instant::now();
            for i in 1..MAX_SEEN_NONCES {
                let mut key = [0u8; 16];
                key[..8].copy_from_slice(&(i as u64).to_be_bytes());
                key[8] = 0xEE;
                seen.insert(key, now);
            }
        }
        // New nonce MUST fail closed with CapacityFull rather than evicting `first_tag`
        assert_eq!(
            state.check_and_record_nonce(b"overflow-nonce"),
            NonceCheckResult::CapacityFull
        );
        // Original nonce MUST still be rejected as Replayed!
        assert_eq!(
            state.check_and_record_nonce(first_tag),
            NonceCheckResult::Replayed
        );

        // Per-IP TCP connection cap strictly bounded to MAX_TCP_CONNS_PER_IP
        let ip = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7));
        let mut guards = Vec::new();
        for _ in 0..MAX_TCP_CONNS_PER_IP {
            guards.push(
                state
                    .try_acquire_per_ip_tcp(ip)
                    .expect("within per-IP TCP cap"),
            );
        }
        assert!(
            state.try_acquire_per_ip_tcp(ip).is_none(),
            "exceeding MAX_TCP_CONNS_PER_IP must be rejected"
        );
        guards.pop();
        assert!(
            state.try_acquire_per_ip_tcp(ip).is_some(),
            "dropping one guard frees one per-IP TCP slot"
        );
    }

    #[test]
    fn relay_punch_nonce_table_isolated_and_active_tunnel_udp_pair_preserved() {
        let state = Arc::new(RelayState::new(RelayConfig::default()));
        // Saturate the separate PLPN punch nonce table; core control nonce table MUST stay healthy!
        for i in 0..MAX_SEEN_PUNCH_NONCES {
            let tag = format!("punch-{i}");
            assert_eq!(
                state.check_and_record_punch_nonce(tag.as_bytes()),
                NonceCheckResult::Accepted
            );
        }
        assert_eq!(
            state.check_and_record_punch_nonce(b"punch-overflow"),
            NonceCheckResult::CapacityFull
        );
        assert_eq!(
            state.check_and_record_nonce(b"register-host-critical-nonce"),
            NonceCheckResult::Accepted,
            "PLPN flood must never starve authenticated control nonces"
        );

        // Active TCP tunnel's UDP pair MUST survive prune_stale() even past 120s idle!
        let ticket_id = 0x4242u64;
        let old_ts = Instant::now() - Duration::from_secs(300);
        state.udp_pairs.lock().unwrap().insert(
            ticket_id,
            UdpRelayPair {
                client_udp_token: [1u8; 16],
                host_udp_token: [2u8; 16],
                host_addr: None,
                client_addr: None,
                pending_client: None,
                pending_host: None,
                last_challenge_client: None,
                last_challenge_host: None,
                last_activity: old_ts,
                tcp_tunnel_active: true,
            },
        );
        let guard = UdpPairGuard {
            state: state.clone(),
            ticket_id,
        };
        state.prune_stale();
        assert!(
            state.udp_pairs.lock().unwrap().contains_key(&ticket_id),
            "active TCP tunnel must pin UDP pair against 120s idle eviction"
        );
        drop(guard);
        assert!(
            !state.udp_pairs.lock().unwrap().contains_key(&ticket_id),
            "UDP pair must be immediately reclaimed when TCP tunnel guard drops"
        );
    }

    #[test]
    fn per_ip_tcp_cap_enforces_limit_and_releases_on_drop() {
        let state = Arc::new(RelayState::new(RelayConfig::default()));
        let ip_a: IpAddr = "198.51.100.7".parse().unwrap();
        let ip_b: IpAddr = "198.51.100.8".parse().unwrap();

        let mut guards = Vec::new();
        for _ in 0..MAX_TCP_CONNS_PER_IP {
            guards.push(
                state
                    .try_acquire_per_ip_tcp(ip_a)
                    .expect("within per-IP TCP cap"),
            );
        }
        assert!(
            state.try_acquire_per_ip_tcp(ip_a).is_none(),
            "connections past MAX_TCP_CONNS_PER_IP must be rejected"
        );
        // Different IP remains completely unaffected
        let _guard_b = state
            .try_acquire_per_ip_tcp(ip_b)
            .expect("distinct IP has its own quota");
        // Dropping one guard for ip_a immediately frees a slot
        guards.pop();
        assert!(state.try_acquire_per_ip_tcp(ip_a).is_some());
    }
}
