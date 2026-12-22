//! Parallel high-speed TLS 1.3 bulk data stream transport (`ALPN: "prismlink-bulk/2"`),
//! single-use transfer token authorization, and deterministic control-plane collision resolution.

use std::collections::HashMap;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::{Arc, Mutex, Weak};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use prismlink_protocol::proto::{BulkStreamAck, BulkStreamHeader, BulkStreamKindProto};
use prismlink_protocol::{DeviceId, IdentityKeypair, ProtocolError, prefers_outbound_over_inbound};
use prost::Message;
use rand::RngCore;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio_rustls::TlsConnector;

use crate::tls::{AlpnRoute, PeerTrustPolicy, build_v2_bulk_client_config, negotiated_alpn_route};
use crate::{NetError, extract_peer_ed25519_identity};

/// Default concurrent `prismlink-bulk/2` streams per peer on direct LAN / Tailscale P2P paths.
pub const MAX_PARALLEL_BULK_DIRECT: usize = 4;
/// Converged `prismlink-bulk/2` concurrency when traversing `prismlink-relay` (protects relay bandwidth
/// while remaining physically isolated from the `prismlink-ctrl/2` control plane).
pub const MAX_PARALLEL_BULK_RELAY: usize = 1;
/// Hard ceiling for serialized `BulkStreamHeader` / `BulkStreamAck` control headers.
pub const BULK_HEADER_MAX_BYTES: usize = 16 * 1024;
/// Default validity window for one-time 32-byte `transfer_token`s minted on the control plane.
pub const BULK_TOKEN_TTL: Duration = Duration::from_secs(60);
/// Global ceiling for concurrently pending unconsumed bulk tokens to bound RAM.
pub const MAX_PENDING_BULK_TOKENS: usize = 1024;
/// Per-peer ceiling so one noisy peer can never evict another peer's pending bulk tokens.
pub const MAX_PENDING_BULK_TOKENS_PER_PEER: usize = 32;
/// Network timeout for TCP connect, TLS 1.3 handshake, and bulk header/ack exchange.
pub const BULK_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(15);

/// Type-erased bidirectional async stream returned by `BulkStreamTransport`.
pub trait AsyncBulkStream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> AsyncBulkStream for T {}

pub type BoxedBulkStream = Box<dyn AsyncBulkStream>;

/// Target endpoint descriptor for opening an on-demand `prismlink-bulk/2` stream.
#[derive(Debug, Clone)]
pub struct BulkConnectTarget {
    pub peer_id: DeviceId,
    pub tcp_addr: SocketAddr,
    pub via_relay: bool,
}

/// Abstract high-speed bulk stream opener (currently TLS 1.3 TCP via `ALPN: "prismlink-bulk/2"`,
/// extensible to direct QUIC data streams without touching any upper plugin).
#[async_trait]
pub trait BulkStreamTransport: Send + Sync {
    async fn open_bulk_stream(
        &self,
        target: &BulkConnectTarget,
        header: BulkStreamHeader,
    ) -> Result<(BoxedBulkStream, BulkStreamAck), NetError>;

    fn max_parallel_streams(&self, via_relay: bool) -> usize {
        if via_relay {
            MAX_PARALLEL_BULK_RELAY
        } else {
            MAX_PARALLEL_BULK_DIRECT
        }
    }
}

/// Write a 4-byte length-prefixed Protobuf message on a bulk stream (pre-payload handshake).
pub async fn write_bulk_proto_msg<W, M>(writer: &mut W, msg: &M) -> Result<(), NetError>
where
    W: AsyncWrite + Unpin,
    M: Message,
{
    let encoded = msg.encode_to_vec();
    if encoded.len() > BULK_HEADER_MAX_BYTES {
        return Err(NetError::Protocol(ProtocolError::InvalidPayload(format!(
            "bulk header {} exceeds limit {}",
            encoded.len(),
            BULK_HEADER_MAX_BYTES
        ))));
    }
    let len_be = (encoded.len() as u32).to_be_bytes();
    writer.write_all(&len_be).await?;
    writer.write_all(&encoded).await?;
    writer.flush().await?;
    Ok(())
}

/// Read a 4-byte length-prefixed Protobuf message from a bulk stream (strictly length-capped).
pub async fn read_bulk_proto_msg<R, M>(reader: &mut R) -> Result<M, NetError>
where
    R: AsyncRead + Unpin,
    M: Message + Default,
{
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).await?;
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > BULK_HEADER_MAX_BYTES {
        return Err(NetError::Protocol(ProtocolError::InvalidPayload(format!(
            "invalid bulk header length {len} (max {BULK_HEADER_MAX_BYTES})"
        ))));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).await?;
    M::decode(buf.as_slice())
        .map_err(|e| NetError::Protocol(ProtocolError::InvalidPayload(e.to_string())))
}

/// Authorization grant associated with a single-use 32-byte `transfer_token`.
#[derive(Debug, Clone)]
pub struct BulkTokenGrant {
    pub peer_id: DeviceId,
    pub plugin_id: String,
    pub kind: BulkStreamKindProto,
    pub item_id: String,
    pub max_bytes: u64,
    pub rate_limit_mbps: u32,
    pub created_at: Instant,
}

/// Single-use, peer-, plugin-, kind-, and item-bound `transfer_token` registry guarding
/// `prismlink-bulk/2` accepts.
#[derive(Debug, Default)]
pub struct BulkTokenRegistry {
    grants: Mutex<HashMap<[u8; 32], BulkTokenGrant>>,
}

impl BulkTokenRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Mint a fresh CSPRNG 32-byte token bound strictly to `(peer_id, plugin_id, kind, item_id)`.
    /// Returns `None` if `item_id` is empty (wildcard tokens are forbidden).
    pub fn issue_token(
        &self,
        peer_id: DeviceId,
        plugin_id: impl Into<String>,
        kind: BulkStreamKindProto,
        item_id: impl Into<String>,
        max_bytes: u64,
        rate_limit_mbps: u32,
    ) -> Option<[u8; 32]> {
        let item_id = item_id.into();
        if item_id.trim().is_empty() {
            return None;
        }
        let now = Instant::now();
        let mut guard = self.grants.lock().unwrap();
        guard.retain(|_, g| now.duration_since(g.created_at) <= BULK_TOKEN_TTL);

        // Enforce per-peer quota by evicting only this peer's oldest pending token.
        let peer_count = guard.values().filter(|g| g.peer_id == peer_id).count();
        if peer_count >= MAX_PENDING_BULK_TOKENS_PER_PEER
            && let Some(oldest_peer_key) = guard
                .iter()
                .filter(|(_, g)| g.peer_id == peer_id)
                .min_by_key(|(_, g)| g.created_at)
                .map(|(k, _)| *k)
        {
            guard.remove(&oldest_peer_key);
        }

        if guard.len() >= MAX_PENDING_BULK_TOKENS
            && let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, g)| g.created_at)
                .map(|(k, _)| *k)
        {
            guard.remove(&oldest_key);
        }

        let mut token = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut token);
        guard.insert(
            token,
            BulkTokenGrant {
                peer_id,
                plugin_id: plugin_id.into(),
                kind,
                item_id,
                max_bytes,
                rate_limit_mbps,
                created_at: now,
            },
        );
        Some(token)
    }

    /// Atomically consume and validate a `transfer_token` presented on an incoming `prismlink-bulk/2` stream.
    pub fn consume_token(
        &self,
        token_slice: &[u8],
        peer_id: DeviceId,
        plugin_id: &str,
        kind: BulkStreamKindProto,
        item_id: &str,
    ) -> Result<BulkTokenGrant, NetError> {
        if token_slice.len() != 32 {
            return Err(NetError::Tls("bulk transfer token must be 32 bytes".into()));
        }
        if item_id.is_empty() {
            return Err(NetError::Tls(
                "bulk transfer item_id must be non-empty".into(),
            ));
        }
        let mut token = [0u8; 32];
        token.copy_from_slice(token_slice);

        let now = Instant::now();
        let mut guard = self.grants.lock().unwrap();
        guard.retain(|_, g| now.duration_since(g.created_at) <= BULK_TOKEN_TTL);

        let Some(grant) = guard.remove(&token) else {
            return Err(NetError::Tls(
                "invalid, expired, or already-consumed bulk transfer token".into(),
            ));
        };
        if grant.peer_id != peer_id {
            return Err(NetError::Tls(format!(
                "bulk transfer token bound to peer {}, rejected for {}",
                grant.peer_id, peer_id
            )));
        }
        if grant.plugin_id != plugin_id || grant.kind != kind || grant.item_id != item_id {
            return Err(NetError::Tls(format!(
                "bulk transfer token scope mismatch: expected ({}, {:?}, {}), got ({}, {:?}, {})",
                grant.plugin_id, grant.kind, grant.item_id, plugin_id, kind, item_id
            )));
        }
        Ok(grant)
    }

    /// Immediately invalidate all pending bulk tokens issued for `peer_id` (called on revoke/disconnect).
    pub fn revoke_peer_tokens(&self, peer_id: DeviceId) {
        self.grants
            .lock()
            .unwrap()
            .retain(|_, g| g.peer_id != peer_id);
    }

    pub fn revoke_plugin_tokens(
        &self,
        peer_id: DeviceId,
        plugin_id: &str,
        revoke: impl Fn(&str, u64) -> bool,
    ) {
        self.grants.lock().unwrap().retain(|_, g| {
            g.peer_id != peer_id || g.plugin_id != plugin_id || !revoke(&g.item_id, g.max_bytes)
        });
    }

    pub fn pending_count(&self) -> usize {
        let now = Instant::now();
        let mut guard = self.grants.lock().unwrap();
        guard.retain(|_, g| now.duration_since(g.created_at) <= BULK_TOKEN_TTL);
        guard.len()
    }
}

/// Wrapper stream that holds a per-peer concurrency semaphore permit until dropped.
struct PermitGuardedStream<S> {
    inner: S,
    _permit: OwnedSemaphorePermit,
}

impl<S: AsyncRead + Unpin> AsyncRead for PermitGuardedStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for PermitGuardedStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// TLS 1.3 TCP implementation of `BulkStreamTransport` using `ALPN: "prismlink-bulk/2"`
/// with adaptive concurrency (`4` direct LAN/P2P, `1` via Relay) and weak-ref semaphore pruning.
pub struct TlsBulkStreamTransport {
    identity: IdentityKeypair,
    peer_semaphores: Mutex<HashMap<(DeviceId, bool), Weak<Semaphore>>>,
}

impl TlsBulkStreamTransport {
    pub fn new(identity: IdentityKeypair) -> Self {
        Self {
            identity,
            peer_semaphores: Mutex::new(HashMap::new()),
        }
    }

    fn semaphore_for(&self, peer_id: DeviceId, via_relay: bool) -> Arc<Semaphore> {
        let limit = self.max_parallel_streams(via_relay);
        let mut map = self.peer_semaphores.lock().unwrap();
        map.retain(|_, w| w.strong_count() > 0);
        if let Some(existing) = map.get(&(peer_id, via_relay)).and_then(Weak::upgrade) {
            return existing;
        }
        let sem = Arc::new(Semaphore::new(limit));
        map.insert((peer_id, via_relay), Arc::downgrade(&sem));
        sem
    }
}

#[async_trait]
impl BulkStreamTransport for TlsBulkStreamTransport {
    async fn open_bulk_stream(
        &self,
        target: &BulkConnectTarget,
        header: BulkStreamHeader,
    ) -> Result<(BoxedBulkStream, BulkStreamAck), NetError> {
        let sem = self.semaphore_for(target.peer_id, target.via_relay);
        let permit = tokio::time::timeout(BULK_HANDSHAKE_TIMEOUT, sem.acquire_owned())
            .await
            .map_err(|_| {
                NetError::Tls("timed out waiting for bulk stream concurrency slot".into())
            })?
            .map_err(|_| NetError::Closed)?;

        let client_cfg =
            build_v2_bulk_client_config(&self.identity, PeerTrustPolicy::Pinned(target.peer_id))?;
        let connector = TlsConnector::from(client_cfg);
        let server_name = ServerName::try_from("localhost")
            .map_err(|e| NetError::Tls(format!("invalid server name: {e}")))?;

        let (tls, ack) = tokio::time::timeout(BULK_HANDSHAKE_TIMEOUT, async {
            let tcp = TcpStream::connect(target.tcp_addr).await?;
            let _ = tcp.set_nodelay(true);
            let mut tls = connector
                .connect(server_name, tcp)
                .await
                .map_err(|e| NetError::Tls(format!("bulk TLS handshake failed: {e}")))?;

            let (_, conn) = tls.get_ref();
            if negotiated_alpn_route(conn.alpn_protocol()) != AlpnRoute::BulkV2 {
                return Err(NetError::Tls(
                    "peer did not negotiate ALPN prismlink-bulk/2".into(),
                ));
            }
            let peer_cert = conn
                .peer_certificates()
                .and_then(|c| c.first())
                .ok_or_else(|| NetError::Certificate("peer presented no certificate".into()))?;
            let (_, verified_id) = extract_peer_ed25519_identity(peer_cert)?;
            if verified_id != target.peer_id {
                return Err(NetError::Certificate(format!(
                    "bulk stream peer mismatch: expected {}, got {}",
                    target.peer_id, verified_id
                )));
            }

            write_bulk_proto_msg(&mut tls, &header).await?;
            let ack: BulkStreamAck = read_bulk_proto_msg(&mut tls).await?;
            if !ack.accepted {
                return Err(NetError::Tls(format!(
                    "bulk stream rejected by peer: {}",
                    ack.reason
                )));
            }
            Ok::<_, NetError>((tls, ack))
        })
        .await
        .map_err(|_| NetError::Tls("timed out during bulk TLS stream handshake".into()))??;

        let guarded = PermitGuardedStream {
            inner: tls,
            _permit: permit,
        };
        Ok((Box::new(guarded), ack))
    }
}

/// Outcome of deterministic bidirectional control-plane collision resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeerCollisionDecision {
    /// Accept/keep the newly arriving connection (and replace any losing duplicate).
    KeepNew,
    /// Reject the newly arriving connection with `PEER_WELCOME_STATUS_DUPLICATE_KEEP_REVERSE`.
    RejectDuplicateKeepReverse,
}

/// Resolve simultaneous bidirectional control-plane dials between `local_id` and `remote_id`.
///
/// Invariant: the connection initiated by the lexicographically greater `DeviceId` ALWAYS wins.
/// - On an **inbound** connection (remote is initiator, local is acceptor):
///   if we already have an active/connecting **outbound** connection to `remote_id`, keep the
///   inbound connection iff `remote_id > local_id`; otherwise return `RejectDuplicateKeepReverse`.
pub fn resolve_inbound_collision(
    local_id: DeviceId,
    remote_id: DeviceId,
    has_active_or_pending_outbound: bool,
) -> PeerCollisionDecision {
    if !has_active_or_pending_outbound {
        return PeerCollisionDecision::KeepNew;
    }
    if prefers_outbound_over_inbound(local_id, remote_id) {
        // Local DeviceId > Remote DeviceId -> our outbound dial wins; reject incoming duplicate.
        PeerCollisionDecision::RejectDuplicateKeepReverse
    } else {
        // Remote DeviceId > Local DeviceId -> remote's dial (this inbound conn) wins.
        PeerCollisionDecision::KeepNew
    }
}
