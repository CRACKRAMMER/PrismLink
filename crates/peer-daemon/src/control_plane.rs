//! Single-port TLS 1.3 ALPN Control Plane server & outbound dialer (`prismlink-ctrl/2` & `prismlink-bulk/2`).

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use bytes::Bytes;
use prismlink_net::{
    AlpnRoute, BulkTokenRegistry, PeerCollisionDecision, PeerTrustPolicy, TcpMuxReader,
    build_v2_control_client_config, build_v2_server_config, export_pake_channel_binding,
    extract_peer_ed25519_identity, negotiated_alpn_route, read_bulk_proto_msg,
    read_tcp_mux_frame_limited, resolve_inbound_collision, write_bulk_proto_msg,
    write_tcp_mux_frame,
};
use prismlink_plugin_core::{
    AndroidHostTier, BulkStreamMeta, ConnectedPeerInfo, ControlPlaneSender, DeviceTrustStore,
    PairedDeviceRecord, PerPeerAcl, PluginBus, PluginError, hex_encode_32, now_unix_secs,
};
use prismlink_protocol::proto::{
    AndroidHostTierProto, BulkStreamAck, BulkStreamHeader, BulkStreamKindProto, ClientAuthClaim,
    ControlEnvelope, KeepalivePing, KeepalivePong, LinkProfileKind, OpenMediaSessionRequest,
    OpenMediaSessionResponse, PakeConfirm, PeerHello, PeerWelcome, PeerWelcomeStatus, PlatformOs,
    PluginEnvelope, client_auth_claim, control_envelope,
};
use prismlink_protocol::{
    CONTROL_FRAME_MAX_POST_AUTH, CONTROL_FRAME_MAX_PRE_AUTH, ChannelId, DeviceId, IdentityKeypair,
    PROTOCOL_VERSION, PrismPakeSession, TcpMuxFrame, prefers_outbound_over_inbound,
};
use prost::Message;
use rand::{Rng, RngCore};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, mpsc, oneshot, watch};
use tokio_rustls::{TlsAcceptor, TlsConnector};
use tracing::{debug, info, warn};

use crate::{DaemonError, MediaSessionBroker};

pub const DEFAULT_PEER_TCP_PORT: u16 = 48990;
pub const CONTROL_OUTBOUND_QUEUE_CAP: usize = 256;
pub const PIN_TTL: Duration = Duration::from_secs(60);
const PRE_AUTH_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_CONCURRENT_PRE_AUTH: usize = 64;
const CONTROL_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(20);
const CONTROL_IDLE_READ_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_CONCURRENT_PLUGIN_DISPATCH_PER_PEER: usize = 16;
const MAX_PIN_FAILURES_PER_IP: u32 = 5;
const MAX_PIN_FAILURES_GLOBAL: usize = 20;
const PIN_RATE_LIMIT_WINDOW: Duration = Duration::from_secs(60);
const SIMULTANEOUS_COLLISION_WINDOW: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ConnDirection {
    Outbound,
    Inbound,
}

#[derive(Debug, Clone)]
pub struct ActivePairPin {
    invitation_id: String,
    generation: u64,
    pub pin: String,
    pub expires_at: Instant,
    pub failed_attempts: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectPeerOutcome {
    Connected,
    DuplicateHandledByReverse,
}

/// Thread-safe registry of active control-plane connections and in-flight media requests.
pub struct PeerConnectionTable {
    active: RwLock<HashMap<DeviceId, ActivePeerConn>>,
    pending_media_responses:
        Mutex<HashMap<(DeviceId, u64), oneshot::Sender<OpenMediaSessionResponse>>>,
    next_request_id: AtomicU64,
}

#[derive(Clone)]
struct ActivePeerConn {
    conn_id: u64,
    direction: ConnDirection,
    established_at: Instant,
    tx: mpsc::Sender<TcpMuxFrame>,
    shutdown_tx: watch::Sender<bool>,
    info: ConnectedPeerInfo,
}

struct ActivatedControlLoop<S> {
    conn_id: u64,
    peer_info: ConnectedPeerInfo,
    reader: tokio::io::ReadHalf<S>,
    tx: mpsc::Sender<TcpMuxFrame>,
    shutdown_tx: watch::Sender<bool>,
    shutdown_rx: watch::Receiver<bool>,
    write_task: tokio::task::JoinHandle<()>,
}

struct PendingMediaResponseGuard<'a> {
    map: &'a Mutex<HashMap<(DeviceId, u64), oneshot::Sender<OpenMediaSessionResponse>>>,
    key: (DeviceId, u64),
}

impl Drop for PendingMediaResponseGuard<'_> {
    fn drop(&mut self) {
        self.map.lock().unwrap().remove(&self.key);
    }
}

impl Default for PeerConnectionTable {
    fn default() -> Self {
        Self::new()
    }
}

impl PeerConnectionTable {
    pub fn new() -> Self {
        Self {
            active: RwLock::new(HashMap::new()),
            pending_media_responses: Mutex::new(HashMap::new()),
            next_request_id: AtomicU64::new(1),
        }
    }

    pub fn next_id(&self) -> u64 {
        self.next_request_id.fetch_add(1, Ordering::AcqRel)
    }

    pub fn is_connected(&self, peer_id: &DeviceId) -> bool {
        self.active.read().unwrap().contains_key(peer_id)
    }

    pub fn connected_count(&self) -> usize {
        self.active.read().unwrap().len()
    }

    pub fn connected_peers(&self) -> Vec<ConnectedPeerInfo> {
        self.active
            .read()
            .unwrap()
            .values()
            .map(|c| c.info.clone())
            .collect()
    }

    /// Only consider an ALREADY established outbound connection when deciding whether to
    /// reject an inbound handshake with `DuplicateKeepReverse`. Never reject a working inbound
    /// link merely because an outbound dial is pending (it may be hanging on a stale IP).
    fn has_active_outbound(&self, peer_id: &DeviceId) -> bool {
        self.active
            .read()
            .unwrap()
            .get(peer_id)
            .is_some_and(|c| c.direction == ConnDirection::Outbound)
    }

    /// Install a newly authenticated connection using deterministic bidirectional tie-breaking.
    ///
    /// Returns `true` if `conn` is now active for `peer_id` (shutting down any superseded socket),
    /// or `false` if a freshly established preferred-direction connection already exists (preventing
    /// simultaneous-dial cross-cancellation where both peers kill each other's surviving socket).
    fn try_insert_active(
        &self,
        local_id: DeviceId,
        peer_id: DeviceId,
        conn: ActivePeerConn,
    ) -> bool {
        let mut guard = self.active.write().unwrap();
        if let Some(old) = guard.get(&peer_id)
            && old.direction != conn.direction
            && old.established_at.elapsed() < SIMULTANEOUS_COLLISION_WINDOW
        {
            let prefer_outbound = prefers_outbound_over_inbound(local_id, peer_id);
            let new_is_preferred = (conn.direction == ConnDirection::Outbound) == prefer_outbound;
            if !new_is_preferred {
                return false;
            }
        }
        if let Some(old) = guard.insert(peer_id, conn) {
            // Immediately signal any superseded connection loop to terminate cleanly
            let _ = old.shutdown_tx.send(true);
        }
        true
    }

    fn remove_if_conn_id(&self, peer_id: &DeviceId, conn_id: u64) -> bool {
        let mut guard = self.active.write().unwrap();
        if guard.get(peer_id).is_some_and(|c| c.conn_id == conn_id) {
            guard.remove(peer_id);
            true
        } else {
            false
        }
    }

    /// Forcefully disconnect an active peer control connection (e.g. on peer revocation).
    pub fn disconnect_peer(&self, peer_id: &DeviceId) -> bool {
        let removed = self.active.write().unwrap().remove(peer_id);
        self.fail_pending_media_for_peer(peer_id);
        if let Some(conn) = removed {
            let _ = conn.shutdown_tx.send(true);
            true
        } else {
            false
        }
    }

    /// Signal all active peer control connections to shut down (called on daemon teardown / pause)
    /// and return all disconnected peer IDs so callers can revoke sessions and bulk tokens.
    pub fn disconnect_all(&self) -> Vec<DeviceId> {
        let conns: Vec<(DeviceId, ActivePeerConn)> = self.active.write().unwrap().drain().collect();
        self.pending_media_responses.lock().unwrap().clear();
        let mut ids = Vec::with_capacity(conns.len());
        for (id, conn) in conns {
            ids.push(id);
            let _ = conn.shutdown_tx.send(true);
        }
        ids
    }

    fn fail_pending_media_for_peer(&self, peer_id: &DeviceId) {
        self.pending_media_responses
            .lock()
            .unwrap()
            .retain(|(pid, _), _| pid != peer_id);
    }

    pub async fn send_control_envelope(
        &self,
        peer_id: DeviceId,
        env: ControlEnvelope,
    ) -> Result<(), DaemonError> {
        let tx = self
            .active
            .read()
            .unwrap()
            .get(&peer_id)
            .map(|c| c.tx.clone())
            .ok_or_else(|| DaemonError::Plugin(PluginError::PeerOffline(peer_id.to_string())))?;
        let frame = TcpMuxFrame::new(
            ChannelId::ControlSignaling,
            Bytes::from(env.encode_to_vec()),
        );
        tx.send(frame)
            .await
            .map_err(|_| DaemonError::Plugin(PluginError::PeerOffline(peer_id.to_string())))
    }

    /// Send an `OpenMediaSessionRequest` over the persistent control plane and wait for the reply.
    pub async fn request_open_media_session(
        &self,
        peer_id: DeviceId,
        mut req: OpenMediaSessionRequest,
        timeout: Duration,
    ) -> Result<OpenMediaSessionResponse, DaemonError> {
        if req.request_id == 0 {
            req.request_id = self.next_id();
        }
        let req_id = req.request_id;
        let (tx, rx) = oneshot::channel();
        self.pending_media_responses
            .lock()
            .unwrap()
            .insert((peer_id, req_id), tx);
        let _guard = PendingMediaResponseGuard {
            map: &self.pending_media_responses,
            key: (peer_id, req_id),
        };

        self.send_control_envelope(
            peer_id,
            ControlEnvelope {
                payload: Some(control_envelope::Payload::OpenMediaSession(req)),
            },
        )
        .await?;

        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(resp)) => Ok(resp),
            Ok(Err(_)) => Err(DaemonError::Media(
                "peer closed connection before replying to OpenMediaSession".into(),
            )),
            Err(_) => Err(DaemonError::Media(
                "OpenMediaSession request timed out".into(),
            )),
        }
    }

    fn complete_media_response(&self, peer_id: DeviceId, resp: OpenMediaSessionResponse) {
        if let Some(tx) = self
            .pending_media_responses
            .lock()
            .unwrap()
            .remove(&(peer_id, resp.request_id))
        {
            let _ = tx.send(resp);
        }
    }
}

#[async_trait]
impl ControlPlaneSender for PeerConnectionTable {
    async fn send_plugin_envelope(
        &self,
        peer_id: DeviceId,
        envelope: PluginEnvelope,
    ) -> Result<(), PluginError> {
        let tx = self
            .active
            .read()
            .unwrap()
            .get(&peer_id)
            .map(|c| c.tx.clone())
            .ok_or_else(|| PluginError::PeerOffline(peer_id.to_string()))?;
        let frame = TcpMuxFrame::new(ChannelId::PluginBus, Bytes::from(envelope.encode_to_vec()));
        tx.send(frame)
            .await
            .map_err(|_| PluginError::PeerOffline(peer_id.to_string()))
    }
}

pub struct ControlPlaneConfig {
    pub device_name: String,
    pub platform: PlatformOs,
    pub supports_remote_host: bool,
    pub android_host_tier: AndroidHostTier,
    pub paired_devices_path: std::path::PathBuf,
}

/// Shared state driving the single-port TLS 1.3 ALPN listener & outbound dialer.
pub struct ControlPlaneCore {
    pub identity: IdentityKeypair,
    pub config: ControlPlaneConfig,
    device_name: RwLock<String>,
    pub trust_store: Arc<RwLock<DeviceTrustStore>>,
    pub connections: Arc<PeerConnectionTable>,
    pub plugin_bus: Arc<PluginBus>,
    pub bulk_tokens: Arc<BulkTokenRegistry>,
    pub media_broker: Arc<MediaSessionBroker>,
    pub(crate) enabled: std::sync::atomic::AtomicBool,
    listen_port: AtomicU16,
    active_pin: Mutex<Option<ActivePairPin>>,
    pin_ip_failures: Mutex<HashMap<IpAddr, (u32, Instant)>>,
    pre_auth_sem: Arc<Semaphore>,
    inbound_bulk_sems: Mutex<HashMap<(DeviceId, bool), Weak<Semaphore>>>,
    last_dial_errors: Mutex<HashMap<DeviceId, String>>,
    discovery_addrs: RwLock<HashMap<DeviceId, (u16, Vec<IpAddr>)>>,
    pub(crate) reconnect_notify: Arc<tokio::sync::Notify>,
    pub(crate) name_change_notify: Arc<tokio::sync::Notify>,
    pub(crate) media_sync_notify: Arc<tokio::sync::Notify>,
}

impl ControlPlaneCore {
    // Retry any failed cleanup from revocation before removing a tombstone.
    // Both pairing directions hold the policy lock here.
    fn clear_legacy_grants(&self, id: &DeviceId) -> Result<(), DaemonError> {
        if let Some(dir) = self.config.paired_devices_path.parent() {
            prismlink_plugin_core::acl::purge_legacy_authorized_client(dir, id)?;
        }
        Ok(())
    }

    pub fn new(
        identity: IdentityKeypair,
        config: ControlPlaneConfig,
        trust_store: Arc<RwLock<DeviceTrustStore>>,
        connections: Arc<PeerConnectionTable>,
        plugin_bus: Arc<PluginBus>,
        bulk_tokens: Arc<BulkTokenRegistry>,
        media_broker: Arc<MediaSessionBroker>,
    ) -> Self {
        let initial_name = config.device_name.clone();
        Self {
            identity,
            config,
            device_name: RwLock::new(initial_name),
            trust_store,
            connections,
            plugin_bus,
            bulk_tokens,
            media_broker,
            enabled: std::sync::atomic::AtomicBool::new(true),
            listen_port: AtomicU16::new(DEFAULT_PEER_TCP_PORT),
            active_pin: Mutex::new(None),
            pin_ip_failures: Mutex::new(HashMap::new()),
            pre_auth_sem: Arc::new(Semaphore::new(MAX_CONCURRENT_PRE_AUTH)),
            inbound_bulk_sems: Mutex::new(HashMap::new()),
            last_dial_errors: Mutex::new(HashMap::new()),
            discovery_addrs: RwLock::new(HashMap::new()),
            reconnect_notify: Arc::new(tokio::sync::Notify::new()),
            name_change_notify: Arc::new(tokio::sync::Notify::new()),
            media_sync_notify: Arc::new(tokio::sync::Notify::new()),
        }
    }

    pub fn device_name(&self) -> String {
        self.device_name.read().unwrap().clone()
    }

    pub fn set_device_name(&self, name: String) {
        *self.device_name.write().unwrap() = name.clone();
        self.plugin_bus.context().set_local_device_name(name);
        self.name_change_notify.notify_waiters();
    }

    pub fn set_dial_error(&self, peer_id: DeviceId, err: Option<String>) {
        let mut guard = self.last_dial_errors.lock().unwrap();
        match err {
            Some(msg) if !msg.trim().is_empty() => {
                guard.insert(peer_id, msg.chars().take(240).collect());
            }
            _ => {
                guard.remove(&peer_id);
            }
        }
    }

    pub fn last_dial_error(&self, peer_id: &DeviceId) -> Option<String> {
        self.last_dial_errors.lock().unwrap().get(peer_id).cloned()
    }

    pub fn clear_all_dial_errors(&self) {
        self.last_dial_errors.lock().unwrap().clear();
    }

    pub fn set_discovered_peer_addrs(&self, peer_id: DeviceId, port: u16, addrs: Vec<IpAddr>) {
        self.discovery_addrs
            .write()
            .unwrap()
            .insert(peer_id, (port, addrs));
    }

    pub fn discovered_peer_addrs(&self, peer_id: &DeviceId) -> Option<(u16, Vec<IpAddr>)> {
        self.discovery_addrs.read().unwrap().get(peer_id).cloned()
    }

    pub fn trigger_reconnect_all(&self) {
        self.clear_all_dial_errors();
        self.reconnect_notify.notify_waiters();
    }

    pub(crate) fn lock_policy(
        &self,
        store: &mut DeviceTrustStore,
    ) -> Result<std::fs::File, DaemonError> {
        let path = &self.config.paired_devices_path;
        let lock = prismlink_plugin_core::acl::lock_store(path.parent().unwrap())?;
        *store = DeviceTrustStore::load_from_path(path)?;
        Ok(lock)
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Acquire)
    }
    pub(crate) fn pause(&self) -> Vec<DeviceId> {
        self.enabled.store(false, Ordering::Release);
        self.active_pin.lock().unwrap().take();
        let disconnected = self.connections.disconnect_all();
        for id in &disconnected {
            self.media_broker.close_sessions_for_peer(*id);
            self.bulk_tokens.revoke_peer_tokens(*id);
        }
        disconnected
    }

    fn current_generation(&self) -> Option<u64> {
        DeviceTrustStore::read_generation(&self.config.paired_devices_path)
    }

    pub fn matches_active_pairing_pin(&self, candidate: &str) -> bool {
        let trimmed = candidate.trim();
        if trimmed.is_empty() {
            return false;
        }
        let guard = self.active_pin.lock().unwrap();
        let Some(active) = guard.as_ref() else {
            return false;
        };
        Instant::now() <= active.expires_at
            && self.current_generation() == Some(active.generation)
            && constant_time_eq_str(trimmed, &active.pin)
    }

    pub(crate) fn pairing_generation(&self) -> Option<String> {
        let guard = self.active_pin.lock().unwrap();
        let active = guard.as_ref()?;
        (Instant::now() <= active.expires_at
            && self.current_generation() == Some(active.generation))
        .then(|| active.invitation_id.clone())
    }

    pub fn issue_pairing_pin(&self) -> String {
        self.issue_invitation()
            .map(|(pin, _)| pin)
            .unwrap_or_default()
    }

    pub(crate) fn issue_invitation(&self) -> Option<(String, String)> {
        let code: u32 = rand::rngs::OsRng.gen_range(0..1_000_000);
        let pin = format!("{code:06}");
        let mut active = self.active_pin.lock().unwrap();
        let Some(generation) = self.current_generation() else {
            *active = None;
            return None;
        };
        let invitation_id = format!("{:032x}", rand::rngs::OsRng.r#gen::<u128>());
        *active = Some(ActivePairPin {
            invitation_id: invitation_id.clone(),
            generation,
            pin: pin.clone(),
            expires_at: Instant::now() + PIN_TTL,
            failed_attempts: 0,
        });
        Some((pin, invitation_id))
    }

    fn peek_active_pin_for_pake(
        &self,
        peer_ip: IpAddr,
    ) -> Result<(String, u64), PeerWelcomeStatus> {
        let now = Instant::now();
        {
            let mut ip_map = self.pin_ip_failures.lock().unwrap();
            if ip_map.len() > 1024 {
                ip_map.retain(|_, (_, ts)| now.duration_since(*ts) <= PIN_RATE_LIMIT_WINDOW);
            }
            if let Some((fails, first_ts)) = ip_map.get(&peer_ip)
                && now.duration_since(*first_ts) <= PIN_RATE_LIMIT_WINDOW
                && *fails >= MAX_PIN_FAILURES_PER_IP
            {
                return Err(PeerWelcomeStatus::RateLimited);
            }
        }

        let mut guard = self.active_pin.lock().unwrap();
        let Some(active) = guard.as_ref() else {
            return Err(PeerWelcomeStatus::PinRequired);
        };
        if now > active.expires_at || self.current_generation() != Some(active.generation) {
            *guard = None;
            return Err(PeerWelcomeStatus::PinRequired);
        }
        Ok((active.pin.clone(), active.generation))
    }

    fn consume_pin_after_pake_success(
        &self,
        peer_ip: IpAddr,
        expected_pin: &str,
        expected_generation: u64,
    ) -> Result<u64, PeerWelcomeStatus> {
        let now = Instant::now();
        let mut guard = self.active_pin.lock().unwrap();
        let Some(active) = guard.as_ref() else {
            return Err(PeerWelcomeStatus::PinInvalid);
        };
        if now > active.expires_at
            || self.current_generation() != Some(active.generation)
            || active.generation != expected_generation
            || !constant_time_eq_str(expected_pin, &active.pin)
        {
            return Err(PeerWelcomeStatus::PinInvalid);
        }
        let generation = active.generation;
        *guard = None;
        self.pin_ip_failures.lock().unwrap().remove(&peer_ip);
        Ok(generation)
    }

    fn record_pin_failure_for_pake(&self, peer_ip: IpAddr) {
        let now = Instant::now();
        {
            let mut ip_map = self.pin_ip_failures.lock().unwrap();
            let entry = ip_map.entry(peer_ip).or_insert((0, now));
            if now.duration_since(entry.1) > PIN_RATE_LIMIT_WINDOW {
                *entry = (1, now);
            } else {
                entry.0 = entry.0.saturating_add(1);
            }
        }
        let mut guard = self.active_pin.lock().unwrap();
        if let Some(active) = guard.as_mut() {
            active.failed_attempts += 1;
            if active.failed_attempts >= MAX_PIN_FAILURES_GLOBAL {
                *guard = None;
            }
        }
    }

    fn inbound_bulk_semaphore(&self, peer_id: DeviceId, via_relay: bool) -> Arc<Semaphore> {
        let mut map = self.inbound_bulk_sems.lock().unwrap();
        map.retain(|_, weak| weak.strong_count() > 0);
        if let Some(existing) = map.get(&(peer_id, via_relay)).and_then(Weak::upgrade) {
            return existing;
        }
        let limit = if via_relay { 1 } else { 4 };
        let sem = Arc::new(Semaphore::new(limit));
        map.insert((peer_id, via_relay), Arc::downgrade(&sem));
        sem
    }

    /// Spawn the single-port TLS 1.3 ALPN listener routing `prismlink-ctrl/2` and `prismlink-bulk/2`.
    pub async fn bind_and_spawn(
        self: &Arc<Self>,
        bind_addr: SocketAddr,
    ) -> Result<(SocketAddr, tokio::task::JoinHandle<()>), DaemonError> {
        let listener = bind_dual_stack_or_single(bind_addr).await?;
        let local_addr = listener.local_addr()?;
        self.listen_port.store(local_addr.port(), Ordering::Release);
        let server_cfg = build_v2_server_config(&self.identity, PeerTrustPolicy::TofuOrAppAuth)?;
        let acceptor = TlsAcceptor::from(server_cfg);
        let core = Arc::clone(self);

        let handle = tokio::spawn(async move {
            info!(%local_addr, "PrismLink 2.0 single-port ALPN server listening");
            loop {
                let (tcp, raw_peer_addr) = match listener.accept().await {
                    Ok(v) => v,
                    Err(err) => {
                        warn!(%err, "control plane accept error");
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        continue;
                    }
                };
                let peer_addr =
                    SocketAddr::new(normalize_peer_ip(raw_peer_addr.ip()), raw_peer_addr.port());
                if !core.enabled() {
                    continue;
                }
                let Ok(pre_auth_permit) = core.pre_auth_sem.clone().try_acquire_owned() else {
                    debug!(%peer_addr, "dropping inbound connection: pre-auth concurrency limit reached");
                    drop(tcp);
                    continue;
                };
                let _ = tcp.set_nodelay(true);
                let acc = acceptor.clone();
                let core_conn = Arc::clone(&core);
                tokio::spawn(async move {
                    if let Err(err) = core_conn
                        .handle_inbound_tcp(acc, tcp, peer_addr, false, pre_auth_permit)
                        .await
                    {
                        debug!(%peer_addr, %err, "inbound ALPN connection ended");
                    }
                });
            }
        });
        Ok((local_addr, handle))
    }

    async fn handle_inbound_tcp(
        self: Arc<Self>,
        acceptor: TlsAcceptor,
        tcp: TcpStream,
        peer_addr: SocketAddr,
        transport_via_relay: bool,
        pre_auth_permit: tokio::sync::OwnedSemaphorePermit,
    ) -> Result<(), DaemonError> {
        let tls = tokio::time::timeout(PRE_AUTH_TIMEOUT, acceptor.accept(tcp))
            .await
            .map_err(|_| DaemonError::Auth("TLS 1.3 accept timed out".into()))?
            .map_err(|e| DaemonError::Auth(format!("TLS 1.3 accept failed: {e}")))?;
        let (_, conn) = tls.get_ref();
        let route = negotiated_alpn_route(conn.alpn_protocol());
        let peer_cert = conn
            .peer_certificates()
            .and_then(|c| c.first())
            .ok_or_else(|| {
                DaemonError::Auth("peer presented no Ed25519 client certificate".into())
            })?;
        let (peer_pubkey, peer_id) = extract_peer_ed25519_identity(peer_cert)?;
        let tls_ekm = export_pake_channel_binding(conn)?;

        match route {
            AlpnRoute::ControlV2 => {
                self.handle_inbound_control_v2(
                    tls,
                    peer_addr,
                    peer_id,
                    peer_pubkey,
                    *tls_ekm,
                    transport_via_relay,
                    pre_auth_permit,
                )
                .await
            }
            AlpnRoute::BulkV2 => {
                self.handle_inbound_bulk_v2(tls, peer_id, peer_pubkey, pre_auth_permit)
                    .await
            }
            AlpnRoute::LegacyOrNone => Err(DaemonError::Auth(
                "client did not negotiate prismlink-ctrl/2 or prismlink-bulk/2 ALPN".into(),
            )),
        }
    }

    async fn handle_inbound_bulk_v2<S>(
        self: Arc<Self>,
        mut tls: S,
        peer_id: DeviceId,
        peer_pubkey: [u8; 32],
        pre_auth_permit: tokio::sync::OwnedSemaphorePermit,
    ) -> Result<(), DaemonError>
    where
        S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    {
        let hdr: BulkStreamHeader =
            tokio::time::timeout(PRE_AUTH_TIMEOUT, read_bulk_proto_msg(&mut tls))
                .await
                .map_err(|_| DaemonError::Auth("BulkStreamHeader read timed out".into()))??;

        let trusted_and_acl_ok = {
            let store = self.trust_store.read().unwrap();
            store.is_trusted_for_collaboration(&peer_id, &peer_pubkey)
                && store
                    .get(&peer_id)
                    .is_some_and(|r| r.acl.allows_plugin(&hdr.plugin_id))
        };
        if !trusted_and_acl_ok {
            let _ = write_bulk_proto_msg(
                &mut tls,
                &BulkStreamAck {
                    accepted: false,
                    resume_offset: 0,
                    total_bytes: 0,
                    rate_limit_mbps: 0,
                    reason: format!(
                        "peer untrusted or plugin '{}' denied by PerPeerAcl",
                        hdr.plugin_id
                    ),
                },
            )
            .await;
            return Err(DaemonError::Plugin(PluginError::AclDenied {
                plugin_id: hdr.plugin_id,
            }));
        }

        let kind = BulkStreamKindProto::try_from(hdr.kind)
            .ok()
            .filter(|k| *k != BulkStreamKindProto::BulkStreamKindUnspecified)
            .ok_or_else(|| DaemonError::Auth("unspecified or unknown bulk stream kind".into()))?;

        let grant = match self.bulk_tokens.consume_token(
            &hdr.transfer_token,
            peer_id,
            &hdr.plugin_id,
            kind,
            &hdr.item_id,
        ) {
            Ok(g) => g,
            Err(err) => {
                let _ = write_bulk_proto_msg(
                    &mut tls,
                    &BulkStreamAck {
                        accepted: false,
                        resume_offset: 0,
                        total_bytes: 0,
                        rate_limit_mbps: 0,
                        reason: err.to_string(),
                    },
                )
                .await;
                return Err(DaemonError::Net(err));
            }
        };

        if hdr.total_bytes > grant.max_bytes {
            let _ = write_bulk_proto_msg(
                &mut tls,
                &BulkStreamAck {
                    accepted: false,
                    resume_offset: 0,
                    total_bytes: 0,
                    rate_limit_mbps: 0,
                    reason: "bulk header total_bytes exceeds granted max_bytes".into(),
                },
            )
            .await;
            return Err(DaemonError::Auth(
                "bulk stream total_bytes exceeds granted limit".into(),
            ));
        }

        let via_relay = self
            .plugin_bus
            .context()
            .connected_peer(&peer_id)
            .is_some_and(|p| p.via_relay);
        let bulk_sem = self.inbound_bulk_semaphore(peer_id, via_relay);
        let Ok(_bulk_permit) = bulk_sem.try_acquire_owned() else {
            let _ = write_bulk_proto_msg(
                &mut tls,
                &BulkStreamAck {
                    accepted: false,
                    resume_offset: 0,
                    total_bytes: 0,
                    rate_limit_mbps: 0,
                    reason: "per-peer inbound parallel bulk stream limit reached".into(),
                },
            )
            .await;
            return Err(DaemonError::Auth(
                "per-peer inbound bulk stream limit exceeded".into(),
            ));
        };

        tokio::time::timeout(
            PRE_AUTH_TIMEOUT,
            write_bulk_proto_msg(
                &mut tls,
                &BulkStreamAck {
                    accepted: true,
                    resume_offset: hdr.offset,
                    total_bytes: hdr.total_bytes.min(grant.max_bytes),
                    rate_limit_mbps: grant.rate_limit_mbps,
                    reason: String::new(),
                },
            ),
        )
        .await
        .map_err(|_| DaemonError::Auth("BulkStreamAck write timed out".into()))??;

        // Release pre-auth slot now that authentication & token check succeeded
        drop(pre_auth_permit);

        let meta = BulkStreamMeta {
            plugin_id: hdr.plugin_id,
            item_id: hdr.item_id,
            kind: hdr.kind,
            offset: hdr.offset,
            total_bytes: hdr.total_bytes,
            max_bytes: grant.max_bytes,
            content_hash: hdr.content_hash,
            rate_limit_mbps: grant.rate_limit_mbps,
        };
        self.plugin_bus
            .dispatch_bulk_stream(peer_id, meta, Box::new(tls))
            .await?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_inbound_control_v2<S>(
        self: Arc<Self>,
        mut tls: S,
        peer_addr: SocketAddr,
        peer_id: DeviceId,
        peer_pubkey: [u8; 32],
        tls_ekm: [u8; 32],
        transport_via_relay: bool,
        pre_auth_permit: tokio::sync::OwnedSemaphorePermit,
    ) -> Result<(), DaemonError>
    where
        S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    {
        let hello_frame = tokio::time::timeout(
            PRE_AUTH_TIMEOUT,
            read_tcp_mux_frame_limited(&mut tls, CONTROL_FRAME_MAX_PRE_AUTH),
        )
        .await
        .map_err(|_| DaemonError::Auth("PeerHello read timed out".into()))??;
        if hello_frame.channel != ChannelId::ControlSignaling {
            return Err(DaemonError::Auth(
                "expected PeerHello on ControlSignaling".into(),
            ));
        }
        let hello = PeerHello::decode(hello_frame.payload.as_ref())
            .map_err(|e| DaemonError::Auth(format!("invalid PeerHello: {e}")))?;

        let claimed_id = DeviceId::try_from_slice(&hello.device_id)?;
        if claimed_id != peer_id || hello.ed25519_pubkey.as_ref() != peer_pubkey.as_slice() {
            return Err(DaemonError::Auth(
                "[ERR_IDENTITY_MISMATCH] PeerHello identity does not match TLS 1.3 Ed25519 certificate".into(),
            ));
        }

        let peer_listen_port = u16::try_from(hello.listen_tcp_port)
            .ok()
            .filter(|&p| p > 0)
            .unwrap_or(DEFAULT_PEER_TCP_PORT);
        let peer_dial_addr = SocketAddr::new(peer_addr.ip(), peer_listen_port);

        // Hard-cut PAKE enforcement: reject legacy plaintext PairingPin immediately.
        if matches!(
            hello.auth.as_ref().and_then(|a| a.method.as_ref()),
            Some(client_auth_claim::Method::PairingPin(_))
        ) {
            self.send_welcome_status(
                &mut tls,
                PeerWelcomeStatus::PinInvalid,
                "[ERR_PROTOCOL_UPGRADE_REQUIRED] plaintext PIN pairing is disabled; please upgrade both devices to PAKE pairing",
                None,
            )
            .await?;
            return Err(DaemonError::Auth(
                "[ERR_PROTOCOL_UPGRADE_REQUIRED] rejected legacy plaintext PIN pairing claim"
                    .into(),
            ));
        }

        // Server-authoritative relay classification (never let client downgrade a relayed transport).
        let via_relay = transport_via_relay
            || matches!(
                LinkProfileKind::try_from(hello.detected_link_profile),
                Ok(LinkProfileKind::RelayTunnel | LinkProfileKind::TailscaleDerp)
            );
        let pake_client_msg = hello.auth.as_ref().and_then(|a| match &a.method {
            Some(client_auth_claim::Method::PakeClientMsg(msg)) => Some(msg.clone()),
            _ => None,
        });
        let explicit_pake_pairing = pake_client_msg.is_some();

        // Authenticate already-trusted peer atomically under a single write lock.
        let trusted_acl = {
            let mut store = self.trust_store.write().unwrap();
            let _lock = self.lock_policy(&mut store)?;
            if !self.enabled() {
                return Err(DaemonError::Auth("collaboration is paused".into()));
            }
            if !explicit_pake_pairing && store.is_trusted_for_collaboration(&peer_id, &peer_pubkey)
            {
                let acl = if let Some(rec) = store.get_mut(&peer_id) {
                    rec.ed25519_pubkey_hex = hex_encode_32(&peer_pubkey);
                    rec.last_seen_unix = now_unix_secs();
                    if !via_relay {
                        rec.tcp_port = peer_listen_port;
                        rec.merge_address(peer_addr.ip());
                    }
                    if !hello.device_name.trim().is_empty() {
                        rec.display_name = hello.device_name.chars().take(64).collect();
                    }
                    rec.acl.clone()
                } else {
                    PerPeerAcl::default()
                };
                store.save_to_path(&self.config.paired_devices_path)?;
                Some(acl)
            } else {
                None
            }
        };

        let effective_acl = if let Some(acl) = trusted_acl {
            acl
        } else if let Some(client_msg) = pake_client_msg {
            let (active_pin, expected_gen) = match self.peek_active_pin_for_pake(peer_addr.ip()) {
                Ok(v) => v,
                Err(status) => {
                    let msg = if status == PeerWelcomeStatus::RateLimited {
                        "[ERR_RATE_LIMITED] too many pairing attempts; wait before generating a new code"
                    } else {
                        "[ERR_PAKE_PIN_INVALID] invalid or missing PIN"
                    };
                    self.send_welcome_status(&mut tls, status, msg, None)
                        .await?;
                    return Err(DaemonError::Auth(msg.into()));
                }
            };
            let challenge = match PrismPakeSession::respond_server(
                &active_pin,
                &tls_ekm,
                &client_msg,
                &peer_pubkey,
                &self.identity.public_key_bytes(),
            ) {
                Ok(c) => c,
                Err(_) => {
                    self.record_pin_failure_for_pake(peer_addr.ip());
                    self.send_welcome_status(
                        &mut tls,
                        PeerWelcomeStatus::PinInvalid,
                        "[ERR_PAKE_PIN_INVALID] invalid PAKE message",
                        None,
                    )
                    .await?;
                    return Err(DaemonError::Auth(
                        "[ERR_PAKE_PIN_INVALID] invalid PAKE client message".into(),
                    ));
                }
            };

            self.send_welcome_pake_challenge(
                &mut tls,
                &challenge.server_msg,
                &challenge.server_confirm,
            )
            .await?;

            let confirm_frame = match tokio::time::timeout(
                PRE_AUTH_TIMEOUT,
                read_tcp_mux_frame_limited(&mut tls, CONTROL_FRAME_MAX_PRE_AUTH),
            )
            .await
            {
                Ok(Ok(frame)) if frame.channel == ChannelId::ControlSignaling => frame,
                _ => {
                    self.record_pin_failure_for_pake(peer_addr.ip());
                    return Err(DaemonError::Auth(
                        "PAKE confirm read failed or timed out".into(),
                    ));
                }
            };
            let confirm = match PakeConfirm::decode(confirm_frame.payload.as_ref()) {
                Ok(c) => c,
                Err(_) => {
                    self.record_pin_failure_for_pake(peer_addr.ip());
                    let _ = self
                        .send_welcome_status(
                            &mut tls,
                            PeerWelcomeStatus::PinInvalid,
                            "invalid PAKE confirmation",
                            None,
                        )
                        .await;
                    return Err(DaemonError::Auth("invalid PakeConfirm frame".into()));
                }
            };
            if challenge
                .verify_client_confirm(&confirm.client_confirm)
                .is_err()
            {
                self.record_pin_failure_for_pake(peer_addr.ip());
                let _ = self
                    .send_welcome_status(
                        &mut tls,
                        PeerWelcomeStatus::PinInvalid,
                        "[ERR_PAKE_PIN_INVALID] invalid or expired PIN",
                        None,
                    )
                    .await;
                return Err(DaemonError::Auth(
                    "[ERR_PAKE_PIN_INVALID] PAKE confirmation failed".into(),
                ));
            }

            let generation = match self.consume_pin_after_pake_success(
                peer_addr.ip(),
                &active_pin,
                expected_gen,
            ) {
                Ok(g) => g,
                Err(status) => {
                    let msg = if status == PeerWelcomeStatus::RateLimited {
                        "[ERR_RATE_LIMITED] too many pairing attempts; wait before generating a new code"
                    } else {
                        "[ERR_PAKE_PIN_INVALID] invalid or expired PIN"
                    };
                    self.send_welcome_status(&mut tls, status, msg, None)
                        .await?;
                    return Err(DaemonError::Auth(msg.into()));
                }
            };

            let now = now_unix_secs();
            let mut store = self.trust_store.write().unwrap();
            let _lock = self.lock_policy(&mut store)?;
            if !self.enabled() {
                return Err(DaemonError::Auth("collaboration is paused".into()));
            }
            if store.revocation_generation() != generation {
                return Err(DaemonError::Auth(
                    "pairing PIN expired during revocation".into(),
                ));
            }
            if store.get(&peer_id).is_some_and(|r| r.revoked) {
                self.clear_legacy_grants(&peer_id)?;
            }
            let existing = store.get(&peer_id).cloned();
            let acl = existing
                .as_ref()
                .filter(|r| !r.revoked)
                .map(|r| r.acl.clone())
                .unwrap_or_default();
            let preserved_alias = existing.as_ref().and_then(|r| r.custom_alias.clone());
            let mut record = PairedDeviceRecord {
                device_id: peer_id,
                ed25519_pubkey_hex: hex_encode_32(&peer_pubkey),
                display_name: if hello.device_name.trim().is_empty() {
                    peer_id.short_fingerprint()
                } else {
                    hello.device_name.chars().take(64).collect()
                },
                custom_alias: preserved_alias,
                platform_os: platform_os_name(hello.platform).to_owned(),
                paired_at_unix: existing
                    .as_ref()
                    .filter(|r| !r.revoked && r.paired_at_unix > 0)
                    .map(|r| r.paired_at_unix)
                    .unwrap_or(now),
                last_seen_unix: now,
                revoked: false,
                trust_source: "pairing_pin".into(),
                addresses: existing.map(|r| r.addresses).unwrap_or_default(),
                tcp_port: peer_listen_port,
                acl: acl.clone(),
            };
            if !via_relay {
                record.merge_address(peer_addr.ip());
            }
            store.upsert(record);
            store.save_to_path(&self.config.paired_devices_path)?;
            acl
        } else {
            self.send_welcome_status(
                &mut tls,
                PeerWelcomeStatus::PinRequired,
                "device not paired; 6-digit pairing PIN required",
                None,
            )
            .await?;
            return Err(DaemonError::Auth("peer requires PIN pairing".into()));
        };

        // Deterministic simultaneous bidirectional dial tie-breaker:
        // Only reject with DuplicateKeepReverse when an outbound link is ALREADY active.
        let has_outbound = self.connections.has_active_outbound(&peer_id);
        // Explicit pairing must deliver Accepted so the initiator can persist
        // trust even when an automatic reverse dial is in flight. Socket
        // arbitration still happens during try_insert_active on both ends.
        if !explicit_pake_pairing
            && resolve_inbound_collision(self.identity.node_id(), peer_id, has_outbound)
                == PeerCollisionDecision::RejectDuplicateKeepReverse
        {
            self.send_welcome_status(
                &mut tls,
                PeerWelcomeStatus::DuplicateKeepReverse,
                "duplicate simultaneous connection resolved to reverse outbound link",
                None,
            )
            .await?;
            return Ok(());
        }

        let max_bulk = if via_relay { 1 } else { 4 };
        let my_plugins = self.plugin_bus.supported_plugin_ids();
        let negotiated_plugins: Vec<String> = my_plugins
            .into_iter()
            .filter(|p| hello.supported_plugins.is_empty() || hello.supported_plugins.contains(p))
            .collect();

        let mut resume_token = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut resume_token);

        let welcome = PeerWelcome {
            protocol_version: u32::from(PROTOCOL_VERSION),
            device_id: Bytes::copy_from_slice(self.identity.node_id().as_bytes()),
            device_name: self.device_name(),
            platform: self.config.platform as i32,
            ed25519_pubkey: Bytes::copy_from_slice(&self.identity.public_key_bytes()),
            status: PeerWelcomeStatus::Accepted as i32,
            message: String::new(),
            negotiated_plugins: negotiated_plugins.clone(),
            effective_acl: Some(effective_acl.to_proto()),
            supports_bulk_streams: true,
            supports_remote_host: self.config.supports_remote_host,
            android_host_tier: AndroidHostTierProto::from(self.config.android_host_tier) as i32,
            resume_token: Bytes::copy_from_slice(&resume_token),
            max_parallel_bulk_streams: max_bulk,
            listen_tcp_port: u32::from(self.listen_port.load(Ordering::Acquire)),
            pake_server_msg: Bytes::new(),
            pake_server_confirm: Bytes::new(),
        };
        tokio::time::timeout(
            PRE_AUTH_TIMEOUT,
            write_tcp_mux_frame(
                &mut tls,
                &TcpMuxFrame::new(
                    ChannelId::ControlSignaling,
                    Bytes::from(welcome.encode_to_vec()),
                ),
            ),
        )
        .await
        .map_err(|_| DaemonError::Auth("PeerWelcome write timed out".into()))??;

        // Release pre-auth slot before entering long-lived authenticated control loop
        drop(pre_auth_permit);

        let peer_info = ConnectedPeerInfo {
            device_id: peer_id,
            display_name: if hello.device_name.trim().is_empty() {
                peer_id.short_fingerprint()
            } else {
                hello.device_name.chars().take(64).collect()
            },
            platform_os: platform_os_name(hello.platform).to_owned(),
            tcp_addr: peer_dial_addr,
            via_relay,
            supported_plugins: negotiated_plugins,
            conn_id: 0,
        };
        let Some(activated) =
            self.activate_control_connection(tls, peer_info, ConnDirection::Inbound)
        else {
            return Ok(());
        };
        let registered = self
            .plugin_bus
            .register_connected_peer(&activated.peer_info);
        self.drive_authenticated_control_loop(activated, registered)
            .await
    }

    async fn send_welcome_status<S: AsyncWrite + Unpin>(
        &self,
        tls: &mut S,
        status: PeerWelcomeStatus,
        msg: &str,
        acl: Option<PerPeerAcl>,
    ) -> Result<(), DaemonError> {
        let welcome = PeerWelcome {
            protocol_version: u32::from(PROTOCOL_VERSION),
            device_id: Bytes::copy_from_slice(self.identity.node_id().as_bytes()),
            device_name: self.device_name(),
            platform: self.config.platform as i32,
            ed25519_pubkey: Bytes::copy_from_slice(&self.identity.public_key_bytes()),
            status: status as i32,
            message: msg.to_owned(),
            negotiated_plugins: Vec::new(),
            effective_acl: acl.map(|a| a.to_proto()),
            supports_bulk_streams: true,
            supports_remote_host: self.config.supports_remote_host,
            android_host_tier: AndroidHostTierProto::from(self.config.android_host_tier) as i32,
            resume_token: Bytes::new(),
            max_parallel_bulk_streams: 0,
            listen_tcp_port: u32::from(self.listen_port.load(Ordering::Acquire)),
            pake_server_msg: Bytes::new(),
            pake_server_confirm: Bytes::new(),
        };
        tokio::time::timeout(
            PRE_AUTH_TIMEOUT,
            write_tcp_mux_frame(
                tls,
                &TcpMuxFrame::new(
                    ChannelId::ControlSignaling,
                    Bytes::from(welcome.encode_to_vec()),
                ),
            ),
        )
        .await
        .map_err(|_| DaemonError::Auth("PeerWelcome status write timed out".into()))??;
        Ok(())
    }

    async fn send_welcome_pake_challenge<S: AsyncWrite + Unpin>(
        &self,
        tls: &mut S,
        server_msg: &[u8; 32],
        server_confirm: &[u8; 32],
    ) -> Result<(), DaemonError> {
        let welcome = PeerWelcome {
            protocol_version: u32::from(PROTOCOL_VERSION),
            device_id: Bytes::copy_from_slice(self.identity.node_id().as_bytes()),
            device_name: self.device_name(),
            platform: self.config.platform as i32,
            ed25519_pubkey: Bytes::copy_from_slice(&self.identity.public_key_bytes()),
            status: PeerWelcomeStatus::PakeChallenge as i32,
            message: String::new(),
            negotiated_plugins: Vec::new(),
            effective_acl: None,
            supports_bulk_streams: true,
            supports_remote_host: self.config.supports_remote_host,
            android_host_tier: AndroidHostTierProto::from(self.config.android_host_tier) as i32,
            resume_token: Bytes::new(),
            max_parallel_bulk_streams: 0,
            listen_tcp_port: u32::from(self.listen_port.load(Ordering::Acquire)),
            pake_server_msg: Bytes::copy_from_slice(server_msg),
            pake_server_confirm: Bytes::copy_from_slice(server_confirm),
        };
        tokio::time::timeout(
            PRE_AUTH_TIMEOUT,
            write_tcp_mux_frame(
                tls,
                &TcpMuxFrame::new(
                    ChannelId::ControlSignaling,
                    Bytes::from(welcome.encode_to_vec()),
                ),
            ),
        )
        .await
        .map_err(|_| DaemonError::Auth("PeerWelcome PAKE challenge write timed out".into()))??;
        Ok(())
    }

    /// Dial a peer over `ALPN: "prismlink-ctrl/2"` and join the symmetric persistent control plane.
    pub async fn connect_to_peer(
        self: &Arc<Self>,
        peer_addr: SocketAddr,
        expected_peer_id: Option<DeviceId>,
        pairing_pin: Option<String>,
        via_relay: bool,
    ) -> Result<(DeviceId, ConnectPeerOutcome), DaemonError> {
        if !self.enabled() {
            return Err(DaemonError::Auth("collaboration is paused".into()));
        }
        self.dial_control_v2_inner(peer_addr, expected_peer_id, pairing_pin, via_relay)
            .await
    }

    async fn dial_control_v2_inner(
        self: &Arc<Self>,
        peer_addr: SocketAddr,
        expected_peer_id: Option<DeviceId>,
        pairing_pin: Option<String>,
        via_relay: bool,
    ) -> Result<(DeviceId, ConnectPeerOutcome), DaemonError> {
        let policy = match expected_peer_id {
            Some(pid) => PeerTrustPolicy::Pinned(pid),
            None => PeerTrustPolicy::TofuOrAppAuth,
        };
        let cfg = build_v2_control_client_config(&self.identity, policy)?;
        let tcp = tokio::time::timeout(PRE_AUTH_TIMEOUT, TcpStream::connect(peer_addr))
            .await
            .map_err(|_| DaemonError::Auth("control plane TCP connect timed out".into()))??;
        let _ = tcp.set_nodelay(true);
        let server_name = ServerName::try_from("localhost")
            .map_err(|e| DaemonError::Auth(format!("invalid server name: {e}")))?;
        let mut tls = tokio::time::timeout(
            PRE_AUTH_TIMEOUT,
            TlsConnector::from(cfg).connect(server_name, tcp),
        )
        .await
        .map_err(|_| DaemonError::Auth("control plane TLS handshake timed out".into()))?
        .map_err(|e| DaemonError::Auth(format!("control plane TLS dial failed: {e}")))?;

        let (_, conn) = tls.get_ref();
        if negotiated_alpn_route(conn.alpn_protocol()) != AlpnRoute::ControlV2 {
            return Err(DaemonError::Auth(
                "peer did not negotiate prismlink-ctrl/2 ALPN".into(),
            ));
        }
        let peer_cert = conn
            .peer_certificates()
            .and_then(|c| c.first())
            .ok_or_else(|| DaemonError::Auth("peer presented no certificate".into()))?;
        let (peer_pubkey, peer_id) = extract_peer_ed25519_identity(peer_cert)?;
        let tls_ekm = export_pake_channel_binding(conn)?;

        let explicit_pin_pairing = pairing_pin.is_some();
        if !explicit_pin_pairing
            && !self
                .trust_store
                .read()
                .unwrap()
                .is_trusted_for_collaboration(&peer_id, &peer_pubkey)
        {
            return Err(DaemonError::Auth(
                "outbound peer is not trusted or was revoked locally; explicit PIN pairing required"
                    .into(),
            ));
        }

        let (mut pake_session, auth) = match pairing_pin {
            Some(pin) => {
                let (sess, client_msg) = PrismPakeSession::start_client(&pin, &tls_ekm);
                (
                    Some(sess),
                    ClientAuthClaim {
                        method: Some(client_auth_claim::Method::PakeClientMsg(
                            Bytes::copy_from_slice(&client_msg),
                        )),
                    },
                )
            }
            None => (
                None,
                ClientAuthClaim {
                    method: Some(client_auth_claim::Method::AlreadyPaired(true)),
                },
            ),
        };
        let hello = PeerHello {
            protocol_version: u32::from(PROTOCOL_VERSION),
            device_id: Bytes::copy_from_slice(self.identity.node_id().as_bytes()),
            device_name: self.device_name(),
            platform: self.config.platform as i32,
            ed25519_pubkey: Bytes::copy_from_slice(&self.identity.public_key_bytes()),
            auth: Some(auth),
            supported_plugins: self.plugin_bus.supported_plugin_ids(),
            supports_bulk_streams: true,
            supports_remote_host: self.config.supports_remote_host,
            android_host_tier: AndroidHostTierProto::from(self.config.android_host_tier) as i32,
            resume_token: Bytes::new(),
            detected_link_profile: if via_relay {
                LinkProfileKind::RelayTunnel as i32
            } else {
                LinkProfileKind::LanDirect as i32
            },
            listen_tcp_port: u32::from(self.listen_port.load(Ordering::Acquire)),
        };
        tokio::time::timeout(
            PRE_AUTH_TIMEOUT,
            write_tcp_mux_frame(
                &mut tls,
                &TcpMuxFrame::new(
                    ChannelId::ControlSignaling,
                    Bytes::from(hello.encode_to_vec()),
                ),
            ),
        )
        .await
        .map_err(|_| DaemonError::Auth("PeerHello write timed out".into()))??;

        let mut pake_verified = false;
        let welcome = loop {
            let welcome_frame = tokio::time::timeout(
                PRE_AUTH_TIMEOUT,
                read_tcp_mux_frame_limited(&mut tls, CONTROL_FRAME_MAX_PRE_AUTH),
            )
            .await
            .map_err(|_| DaemonError::Auth("PeerWelcome read timed out".into()))??;
            if welcome_frame.channel != ChannelId::ControlSignaling {
                return Err(DaemonError::Auth(
                    "expected PeerWelcome on ControlSignaling".into(),
                ));
            }
            let w = PeerWelcome::decode(welcome_frame.payload.as_ref())
                .map_err(|e| DaemonError::Auth(format!("invalid PeerWelcome: {e}")))?;

            let welcome_id = DeviceId::try_from_slice(&w.device_id)?;
            if welcome_id != peer_id || w.ed25519_pubkey.as_ref() != peer_pubkey.as_slice() {
                return Err(DaemonError::Auth(
                    "[ERR_IDENTITY_MISMATCH] PeerWelcome identity does not match TLS 1.3 Ed25519 certificate".into(),
                ));
            }

            let st = PeerWelcomeStatus::try_from(w.status).unwrap_or(PeerWelcomeStatus::Rejected);
            if st == PeerWelcomeStatus::PakeChallenge {
                let Some(sess) = pake_session.as_mut() else {
                    return Err(DaemonError::Auth(
                        "unexpected PAKE challenge when not performing PIN pairing".into(),
                    ));
                };
                if pake_verified {
                    return Err(DaemonError::Auth(
                        "duplicate PAKE challenge from peer".into(),
                    ));
                }
                let client_confirm = sess
                    .finish_client(
                        &w.pake_server_msg,
                        &w.pake_server_confirm,
                        &self.identity.public_key_bytes(),
                        &peer_pubkey,
                    )
                    .map_err(|_| {
                        DaemonError::Auth(
                            "[ERR_PAKE_PIN_INVALID] Pairing code verification failed (wrong or expired PIN)".into(),
                        )
                    })?;
                let confirm_msg = PakeConfirm {
                    client_confirm: Bytes::copy_from_slice(&client_confirm),
                };
                tokio::time::timeout(
                    PRE_AUTH_TIMEOUT,
                    write_tcp_mux_frame(
                        &mut tls,
                        &TcpMuxFrame::new(
                            ChannelId::ControlSignaling,
                            Bytes::from(confirm_msg.encode_to_vec()),
                        ),
                    ),
                )
                .await
                .map_err(|_| DaemonError::Auth("PakeConfirm write timed out".into()))??;
                pake_verified = true;
                continue;
            }
            break w;
        };

        let peer_listen_port = u16::try_from(welcome.listen_tcp_port)
            .ok()
            .filter(|&p| p > 0)
            .unwrap_or(peer_addr.port());
        let peer_dial_addr = SocketAddr::new(peer_addr.ip(), peer_listen_port);

        let status =
            PeerWelcomeStatus::try_from(welcome.status).unwrap_or(PeerWelcomeStatus::Rejected);
        if explicit_pin_pairing && status == PeerWelcomeStatus::Accepted && !pake_verified {
            return Err(DaemonError::Auth(
                "[ERR_PROTOCOL_UPGRADE_REQUIRED] peer skipped PAKE challenge during PIN pairing; please upgrade both devices".into(),
            ));
        }
        match status {
            PeerWelcomeStatus::Accepted => {
                // Persist/refresh peer in our trust store (NEVER auto-trust or un-revoke without explicit PIN!)
                {
                    let mut store = self.trust_store.write().unwrap();
                    let _lock = self.lock_policy(&mut store)?;
                    if !self.enabled() {
                        return Err(DaemonError::Auth("collaboration is paused".into()));
                    }
                    let now = now_unix_secs();
                    if explicit_pin_pairing {
                        if let Some(existing) = store.get_mut(&peer_id) {
                            existing.ed25519_pubkey_hex = hex_encode_32(&peer_pubkey);
                            existing.last_seen_unix = now;
                            if existing.revoked {
                                self.clear_legacy_grants(&peer_id)?;
                                existing.paired_at_unix = now;
                                existing.acl = PerPeerAcl::default();
                            }
                            existing.platform_os = platform_os_name(welcome.platform).to_owned();
                            existing.revoked = false;
                            existing.trust_source = "pairing_pin".into();
                            existing.tcp_port = peer_listen_port;
                            if !via_relay {
                                existing.merge_address(normalize_peer_ip(peer_addr.ip()));
                            }
                            if !welcome.device_name.trim().is_empty() {
                                existing.display_name =
                                    welcome.device_name.chars().take(64).collect();
                            }
                        } else {
                            let mut record = PairedDeviceRecord {
                                device_id: peer_id,
                                ed25519_pubkey_hex: hex_encode_32(&peer_pubkey),
                                display_name: if welcome.device_name.trim().is_empty() {
                                    peer_id.short_fingerprint()
                                } else {
                                    welcome.device_name.chars().take(64).collect()
                                },
                                custom_alias: None,
                                platform_os: platform_os_name(welcome.platform).to_owned(),
                                paired_at_unix: now,
                                last_seen_unix: now,
                                revoked: false,
                                trust_source: "pairing_pin".into(),
                                addresses: Vec::new(),
                                tcp_port: peer_listen_port,
                                acl: PerPeerAcl::default(),
                            };
                            if !via_relay {
                                record.merge_address(normalize_peer_ip(peer_addr.ip()));
                            }
                            store.upsert(record);
                        }
                    } else if store.is_trusted_for_collaboration(&peer_id, &peer_pubkey) {
                        if let Some(existing) = store.get_mut(&peer_id) {
                            existing.ed25519_pubkey_hex = hex_encode_32(&peer_pubkey);
                            existing.last_seen_unix = now;
                            existing.tcp_port = peer_listen_port;
                            if !via_relay {
                                existing.merge_address(normalize_peer_ip(peer_addr.ip()));
                            }
                            if !welcome.device_name.trim().is_empty() {
                                existing.display_name =
                                    welcome.device_name.chars().take(64).collect();
                            }
                        }
                    } else {
                        return Err(DaemonError::Auth(
                            "peer trust revoked during outbound handshake".into(),
                        ));
                    }
                    store.save_to_path(&self.config.paired_devices_path)?;
                }

                let peer_info = ConnectedPeerInfo {
                    device_id: peer_id,
                    display_name: if welcome.device_name.trim().is_empty() {
                        peer_id.short_fingerprint()
                    } else {
                        welcome.device_name.chars().take(64).collect()
                    },
                    platform_os: platform_os_name(welcome.platform).to_owned(),
                    tcp_addr: peer_dial_addr,
                    via_relay,
                    supported_plugins: welcome.negotiated_plugins,
                    conn_id: 0,
                };
                // Install synchronously BEFORE returning (and before dropping `_pending_guard`)
                // so no scheduling gap exists where a reverse inbound dial could slip past
                // tie-breaking and trigger cross-cancellation.
                let Some(activated) =
                    self.activate_control_connection(tls, peer_info, ConnDirection::Outbound)
                else {
                    return Ok((peer_id, ConnectPeerOutcome::DuplicateHandledByReverse));
                };
                // Register synchronously and spawn with zero intervening `.await` points so
                // caller timeout cancellation can never leak `ActivePeerConn` or `write_task`.
                let registered = self
                    .plugin_bus
                    .register_connected_peer(&activated.peer_info);
                let core_loop = Arc::clone(self);
                tokio::spawn(async move {
                    let _ = core_loop
                        .drive_authenticated_control_loop(activated, registered)
                        .await;
                });
                Ok((peer_id, ConnectPeerOutcome::Connected))
            }
            PeerWelcomeStatus::DuplicateKeepReverse => {
                // Verify the reverse link is actually live locally instead of reporting false success.
                for _ in 0..30 {
                    if self.connections.is_connected(&peer_id) {
                        self.set_dial_error(peer_id, None);
                        return Ok((peer_id, ConnectPeerOutcome::DuplicateHandledByReverse));
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(DaemonError::Auth(
                    "peer reported duplicate reverse connection, but reverse link did not arrive"
                        .into(),
                ))
            }
            other => Err(DaemonError::Auth(format!(
                "peer rejected control plane handshake ({other:?}): {}",
                welcome.message
            ))),
        }
    }

    fn activate_control_connection<S>(
        &self,
        tls: S,
        mut peer_info: ConnectedPeerInfo,
        direction: ConnDirection,
    ) -> Option<ActivatedControlLoop<S>>
    where
        S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    {
        let peer_id = peer_info.device_id;
        if !self.enabled() {
            return None;
        }
        let conn_id = self.connections.next_id();
        peer_info.conn_id = conn_id;

        let (tx, mut rx) = mpsc::channel::<TcpMuxFrame>(CONTROL_OUTBOUND_QUEUE_CAP);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        if !self.connections.try_insert_active(
            self.identity.node_id(),
            peer_id,
            ActivePeerConn {
                conn_id,
                direction,
                established_at: Instant::now(),
                tx: tx.clone(),
                shutdown_tx: shutdown_tx.clone(),
                info: peer_info.clone(),
            },
        ) {
            return None;
        }

        if !self.enabled() {
            self.connections.disconnect_peer(&peer_id);
            return None;
        }
        self.set_dial_error(peer_id, None);
        let (reader, mut writer) = tokio::io::split(tls);
        let write_shutdown_tx = shutdown_tx.clone();
        let write_task = tokio::spawn(async move {
            while let Some(frame) = rx.recv().await {
                if write_tcp_mux_frame(&mut writer, &frame).await.is_err() {
                    let _ = write_shutdown_tx.send(true);
                    break;
                }
            }
        });

        Some(ActivatedControlLoop {
            conn_id,
            peer_info,
            reader,
            tx,
            shutdown_tx,
            shutdown_rx,
            write_task,
        })
    }

    async fn drive_authenticated_control_loop<S>(
        self: Arc<Self>,
        activated: ActivatedControlLoop<S>,
        run_connect_hooks: bool,
    ) -> Result<(), DaemonError>
    where
        S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
    {
        let ActivatedControlLoop {
            conn_id,
            peer_info,
            reader,
            tx,
            shutdown_tx,
            mut shutdown_rx,
            write_task,
        } = activated;
        let peer_id = peer_info.device_id;

        if run_connect_hooks {
            self.plugin_bus
                .dispatch_peer_connected_hooks(peer_info.clone())
                .await;
            self.media_sync_notify.notify_one();
        }

        let plugin_sem = Arc::new(Semaphore::new(MAX_CONCURRENT_PLUGIN_DISPATCH_PER_PEER));
        let open_media_sem = Arc::new(Semaphore::new(4));
        let mut ping_interval = tokio::time::interval(CONTROL_KEEPALIVE_INTERVAL);
        ping_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        ping_interval.tick().await; // consume initial immediate tick
        let mut mux_reader = TcpMuxReader::with_limit(reader, CONTROL_FRAME_MAX_POST_AUTH);
        let mut idle_deadline = tokio::time::Instant::now() + CONTROL_IDLE_READ_TIMEOUT;

        let read_res: Result<(), DaemonError> = loop {
            if *shutdown_rx.borrow() {
                break Ok(());
            }
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break Ok(());
                    }
                }
                _ = ping_interval.tick() => {
                    let ping = ControlEnvelope {
                        payload: Some(control_envelope::Payload::Ping(KeepalivePing {
                            nonce: rand::rngs::OsRng.next_u64(),
                            sent_at_us: now_unix_secs().saturating_mul(1_000_000),
                        })),
                    };
                    let _ = tx.try_send(TcpMuxFrame::new(
                        ChannelId::ControlSignaling,
                        Bytes::from(ping.encode_to_vec()),
                    ));
                }
                frame_res = tokio::time::timeout_at(idle_deadline, mux_reader.next_frame()) => {
                    let frame = match frame_res {
                        Ok(Ok(f)) => f,
                        Ok(Err(_)) | Err(_) => break Ok(()),
                    };
                    idle_deadline = tokio::time::Instant::now() + CONTROL_IDLE_READ_TIMEOUT;
                    match frame.channel {
                        ChannelId::PluginBus => {
                            if let Ok(env) = PluginEnvelope::decode(frame.payload.as_ref()) {
                                let bus = Arc::clone(&self.plugin_bus);
                                if let Ok(permit) = plugin_sem.clone().try_acquire_owned() {
                                    tokio::spawn(async move {
                                        let _permit = permit;
                                        if let Err(err) = bus.dispatch_message(peer_id, env).await {
                                            debug!(%peer_id, %err, "plugin message handling returned error");
                                        }
                                    });
                                } else {
                                    warn!(%peer_id, "dropping inbound plugin message: per-peer dispatch queue saturated");
                                }
                            }
                        }
                        ChannelId::ControlSignaling => {
                            if let Ok(ctrl) = ControlEnvelope::decode(frame.payload.as_ref()) {
                                self.handle_control_message(
                                    peer_id,
                                    &peer_info.display_name,
                                    &tx,
                                    &shutdown_rx,
                                    &open_media_sem,
                                    ctrl,
                                );
                            }
                        }
                        _ => {
                            debug!(%peer_id, ch = ?frame.channel, "ignoring non-control channel on ctrl/2");
                        }
                    }
                }
            }
        };

        let _ = shutdown_tx.send(true);
        write_task.abort();
        let removed_active = self.connections.remove_if_conn_id(&peer_id, conn_id);
        if removed_active {
            self.connections.fail_pending_media_for_peer(&peer_id);
            self.media_broker.close_sessions_for_peer(peer_id);
            self.bulk_tokens.revoke_peer_tokens(peer_id);
        }
        // Always invoke conn_id-guarded plugin disconnect (no-op if a newer conn_id replaced us)
        self.plugin_bus
            .notify_peer_disconnected_conn(peer_id, conn_id)
            .await;
        read_res
    }

    fn handle_control_message(
        self: &Arc<Self>,
        peer_id: DeviceId,
        peer_name: &str,
        tx: &mpsc::Sender<TcpMuxFrame>,
        shutdown_rx: &watch::Receiver<bool>,
        open_media_sem: &Arc<Semaphore>,
        ctrl: ControlEnvelope,
    ) {
        let Some(payload) = ctrl.payload else {
            return;
        };
        match payload {
            control_envelope::Payload::Ping(ping) => {
                let pong = ControlEnvelope {
                    payload: Some(control_envelope::Payload::Pong(KeepalivePong {
                        nonce: ping.nonce,
                        echoed_sent_at_us: ping.sent_at_us,
                        responder_at_us: now_unix_secs().saturating_mul(1_000_000),
                    })),
                };
                // Never block the read loop on a full outbound channel
                let _ = tx.try_send(TcpMuxFrame::new(
                    ChannelId::ControlSignaling,
                    Bytes::from(pong.encode_to_vec()),
                ));
            }
            control_envelope::Payload::OpenMediaSession(req) => {
                let Ok(permit) = open_media_sem.clone().try_acquire_owned() else {
                    warn!(%peer_id, "rejecting OpenMediaSession: per-peer concurrency limit reached");
                    let reply = ControlEnvelope {
                        payload: Some(control_envelope::Payload::OpenMediaSessionResponse(
                            OpenMediaSessionResponse {
                                request_id: req.request_id,
                                status: prismlink_protocol::proto::OpenMediaSessionStatus::HostUnavailable as i32,
                                media_session_id: 0,
                                host_udp_port: 0,
                                assigned_display_id: 0,
                                message: "too many concurrent OpenMediaSession requests".into(),
                                audio_degraded: false,
                            },
                        )),
                    };
                    let _ = tx.try_send(TcpMuxFrame::new(
                        ChannelId::ControlSignaling,
                        Bytes::from(reply.encode_to_vec()),
                    ));
                    return;
                };
                let broker = Arc::clone(&self.media_broker);
                let tx_reply = tx.clone();
                let liveness = shutdown_rx.clone();
                let name = peer_name.to_owned();
                tokio::spawn(async move {
                    let _permit = permit;
                    let resp = broker
                        .handle_open_request_with_liveness(peer_id, &name, req, Some(liveness))
                        .await;
                    let reply = ControlEnvelope {
                        payload: Some(control_envelope::Payload::OpenMediaSessionResponse(resp)),
                    };
                    let _ = tx_reply
                        .send(TcpMuxFrame::new(
                            ChannelId::ControlSignaling,
                            Bytes::from(reply.encode_to_vec()),
                        ))
                        .await;
                });
            }
            control_envelope::Payload::OpenMediaSessionResponse(resp) => {
                self.connections.complete_media_response(peer_id, resp);
            }
            control_envelope::Payload::CloseMediaSession(close) => {
                self.media_broker
                    .close_session_for_peer(peer_id, close.media_session_id);
            }
            _ => {}
        }
    }
}

fn normalize_peer_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6
            .to_ipv4_mapped()
            .map(IpAddr::V4)
            .unwrap_or(IpAddr::V6(v6)),
        IpAddr::V4(v4) => IpAddr::V4(v4),
    }
}

async fn bind_dual_stack_or_single(bind_addr: SocketAddr) -> std::io::Result<TcpListener> {
    if bind_addr.ip() == IpAddr::V4(Ipv4Addr::UNSPECIFIED) {
        let v6_addr = SocketAddr::from((Ipv6Addr::UNSPECIFIED, bind_addr.port()));
        let attempt = (|| -> std::io::Result<std::net::TcpListener> {
            let sock = socket2::Socket::new(
                socket2::Domain::IPV6,
                socket2::Type::STREAM,
                Some(socket2::Protocol::TCP),
            )?;
            sock.set_only_v6(false)?;
            sock.set_reuse_address(true)?;
            sock.bind(&v6_addr.into())?;
            sock.listen(128)?;
            sock.set_nonblocking(true)?;
            Ok(sock.into())
        })();
        if let Ok(std_listener) = attempt
            && let Ok(tokio_listener) = TcpListener::from_std(std_listener)
        {
            return Ok(tokio_listener);
        }
    }
    TcpListener::bind(bind_addr).await
}

fn platform_os_name(proto_os: i32) -> &'static str {
    match PlatformOs::try_from(proto_os).unwrap_or(PlatformOs::Unspecified) {
        PlatformOs::Linux => "linux",
        PlatformOs::Windows => "windows",
        PlatformOs::Macos => "macos",
        PlatformOs::Android => "android",
        PlatformOs::Web => "web",
        PlatformOs::Unspecified => "unknown",
    }
}

fn constant_time_eq_str(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
