use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use prismlink_net::TailscaleWhoIs;
use prismlink_protocol::{NodeId, PairUriPayload};
use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::{HostError, atomic_write_secret};

pub const DEFAULT_PIN_TTL: Duration = Duration::from_secs(60);
/// Maximum failed PIN attempts allowed against one issued 6-digit PIN across ALL IPs before burning it (C-1).
pub const MAX_GLOBAL_PIN_FAILURES: usize = 5;
/// Maximum host-wide failed unattended-password attempts within `PinRateLimiter::WINDOW` (60s)
/// across all IPs / relayed keypairs (H-4).
pub const MAX_GLOBAL_PASSWORD_FAILURES: usize = 20;

/// Sliding-window per-IP PIN brute-force rate limiter (`5 failures / 60s`) with bounded IP tracking
/// so attackers cannot exhaust Host RAM by cycling spoofed/IPv6 addresses (C-1 & M-3).
#[derive(Debug, Default)]
pub struct PinRateLimiter {
    failures: HashMap<IpAddr, VecDeque<Instant>>,
}

impl PinRateLimiter {
    pub const MAX_FAILURES_PER_WINDOW: usize = 5;
    pub const WINDOW: Duration = Duration::from_secs(60);
    pub const MAX_TRACKED_IPS: usize = 4096;

    fn prune(&mut self, now: Instant) {
        self.failures.retain(|_, entries| {
            while let Some(&ts) = entries.front() {
                if now.duration_since(ts) > Self::WINDOW {
                    entries.pop_front();
                } else {
                    break;
                }
            }
            !entries.is_empty()
        });
    }

    pub fn is_blocked(&mut self, ip: IpAddr, now: Instant) -> bool {
        let Some(entries) = self.failures.get_mut(&ip) else {
            return false;
        };
        while let Some(&ts) = entries.front() {
            if now.duration_since(ts) > Self::WINDOW {
                entries.pop_front();
            } else {
                break;
            }
        }
        let blocked = entries.len() >= Self::MAX_FAILURES_PER_WINDOW;
        if entries.is_empty() {
            self.failures.remove(&ip);
        }
        blocked
    }

    pub fn retry_after_secs(&mut self, ip: IpAddr, now: Instant) -> u64 {
        if let Some(entries) = self.failures.get(&ip)
            && let Some(&oldest) = entries.front()
        {
            let elapsed = now.duration_since(oldest);
            return Self::WINDOW.saturating_sub(elapsed).as_secs().max(1);
        }
        Self::WINDOW.as_secs()
    }

    pub fn record_failure(&mut self, ip: IpAddr, now: Instant) {
        if self.failures.len() >= Self::MAX_TRACKED_IPS && !self.failures.contains_key(&ip) {
            self.prune(now);
            if self.failures.len() >= Self::MAX_TRACKED_IPS {
                // Evict one arbitrary stale entry so map memory stays strictly bounded.
                if let Some(evict_ip) = self.failures.keys().next().copied() {
                    self.failures.remove(&evict_ip);
                }
            }
        }
        let entries = self.failures.entry(ip).or_default();
        while let Some(&ts) = entries.front() {
            if now.duration_since(ts) > Self::WINDOW {
                entries.pop_front();
            } else {
                break;
            }
        }
        entries.push_back(now);
    }

    pub fn record_success(&mut self, ip: IpAddr) {
        self.failures.remove(&ip);
    }

    /// Roll back only the most recent pre-reserved failure timestamp for `ip` (e.g. when an
    /// Argon2id concurrency semaphore times out) without clearing prior brute-force strikes (H-1).
    pub fn rollback_single_failure(&mut self, ip: IpAddr) {
        let should_remove = if let Some(entries) = self.failures.get_mut(&ip) {
            entries.pop_back();
            entries.is_empty()
        } else {
            false
        };
        if should_remove {
            self.failures.remove(&ip);
        }
    }
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorizedClient {
    pub client_id: NodeId,
    pub client_name: String,
    /// Hex-encoded 32-byte Ed25519 verifying key.
    pub ed25519_pubkey_hex: String,
    pub trust_source: TrustSource,
    /// Per-device opt-in allowing this paired client to unlock an active OS lock screen
    /// or login greeter upon connecting (must ALSO be requested by the client for this host).
    #[serde(default)]
    pub allow_auto_unlock: bool,
    /// Per-device bypass of the Host operator approval prompt when `require_session_approval` is enabled.
    /// Defaults to `true` for backward compatibility with existing paired devices.
    #[serde(default = "default_true")]
    pub skip_approval: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrustSource {
    PairingPin,
    TailscaleWhoIs,
    PreProvisioned,
    UnattendedPassword,
}

/// Fine-grained live per-session capability permissions controlled by the Host (RustDesk-style).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionPermissions {
    pub allow_keyboard_mouse: bool,
    pub allow_gamepad: bool,
    pub allow_clipboard: bool,
    pub allow_file_transfer: bool,
    pub allow_remote_power: bool,
    pub view_only: bool,
}

impl Default for SessionPermissions {
    fn default() -> Self {
        Self {
            allow_keyboard_mouse: true,
            allow_gamepad: true,
            allow_clipboard: true,
            allow_file_transfer: true,
            allow_remote_power: true,
            view_only: false,
        }
    }
}

impl SessionPermissions {
    pub fn view_only_preset() -> Self {
        Self {
            allow_keyboard_mouse: false,
            allow_gamepad: false,
            allow_clipboard: false,
            allow_file_transfer: false,
            allow_remote_power: false,
            view_only: true,
        }
    }

    pub fn can_keyboard_mouse(&self) -> bool {
        !self.view_only && self.allow_keyboard_mouse
    }

    pub fn can_gamepad(&self) -> bool {
        !self.view_only && self.allow_gamepad
    }

    pub fn can_clipboard(&self) -> bool {
        !self.view_only && self.allow_clipboard
    }

    pub fn can_file_transfer(&self) -> bool {
        !self.view_only && self.allow_file_transfer
    }

    pub fn can_remote_power(&self) -> bool {
        !self.view_only && self.allow_remote_power
    }

    pub fn can_mutate_host_state(&self) -> bool {
        !self.view_only
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ResumableSessionEntry {
    pub client_node_id: NodeId,
    pub resume_token: [u8; 32],
    pub permissions: SessionPermissions,
    pub via: TrustSource,
    pub was_explicitly_approved: bool,
    pub expires_at: Instant,
}

/// Snapshot of an incoming remote connection awaiting Host-side operator approval (30s window).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingApprovalInfo {
    pub request_id: String,
    pub client_id: String,
    pub client_name: String,
    pub peer_addr: String,
    pub via: String,
    pub requested_at_unix: u64,
    pub remaining_secs: u64,
}

/// Host operator decision for a pending incoming session approval request.
#[derive(Debug, Clone)]
pub enum ApprovalDecision {
    Accept(SessionPermissions),
    Reject(String),
}

/// Hash a fixed unattended access password with Argon2id (random 128-bit salt, PHC string).
pub fn hash_unattended_password(password: &str) -> Result<String, HostError> {
    use argon2::password_hash::{PasswordHasher, SaltString};
    use argon2::{Algorithm, Argon2, Params, Version};

    let len = password.len();
    if !(8..=128).contains(&len) {
        return Err(HostError::Config(
            "unattended password must be between 8 and 128 characters".into(),
        ));
    }
    let salt = SaltString::generate(&mut rand::rngs::OsRng);
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, Params::default());
    let hash = argon2
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| HostError::Config(format!("Argon2id password hashing failed: {e}")))?;
    Ok(hash.to_string())
}

/// Constant-time Argon2id PHC password hash verification.
pub fn verify_unattended_password_hash(password: &str, phc_hash: &str) -> bool {
    use argon2::Argon2;
    use argon2::password_hash::{PasswordHash, PasswordVerifier};

    let Ok(parsed) = PasswordHash::new(phc_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct TrustStoreFile {
    #[serde(default)]
    clients: Vec<AuthorizedClient>,
}

/// Persistent human-readable TOML trust store (`authorized_clients.toml`) enabling both
/// runtime pairing persistence and headless Ed25519 pre-provisioning.
#[derive(Debug, Clone, Default)]
pub struct TrustStore {
    clients: BTreeMap<NodeId, AuthorizedClient>,
}

impl TrustStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load_from_path(path: &Path) -> Result<Self, HostError> {
        if !path.exists() {
            return Ok(Self::new());
        }
        let raw = std::fs::read_to_string(path)?;
        Self::from_toml_str(&raw)
    }

    pub fn from_toml_str(raw: &str) -> Result<Self, HostError> {
        let parsed: TrustStoreFile = toml::from_str(raw)
            .map_err(|e| HostError::Config(format!("invalid trust store toml: {e}")))?;
        let mut clients = BTreeMap::new();
        for c in parsed.clients {
            clients.insert(c.client_id, c);
        }
        Ok(Self { clients })
    }

    pub fn to_toml_string(&self) -> Result<String, HostError> {
        let file = TrustStoreFile {
            clients: self.clients.values().cloned().collect(),
        };
        toml::to_string_pretty(&file)
            .map_err(|e| HostError::Config(format!("failed to serialize trust store: {e}")))
    }

    pub fn save_to_path(&self, path: &Path) -> Result<(), HostError> {
        let data = self.to_toml_string()?;
        atomic_write_secret(path, data.as_bytes())
    }

    pub fn is_authorized(&self, client_id: &NodeId, pubkey: &[u8; 32]) -> bool {
        let expected_hex = hex_encode_32(pubkey);
        self.clients
            .get(client_id)
            .is_some_and(|c| c.ed25519_pubkey_hex.eq_ignore_ascii_case(&expected_hex))
    }

    pub fn get(&self, client_id: &NodeId) -> Option<&AuthorizedClient> {
        self.clients.get(client_id)
    }

    pub fn get_mut(&mut self, client_id: &NodeId) -> Option<&mut AuthorizedClient> {
        self.clients.get_mut(client_id)
    }

    pub fn insert(&mut self, entry: AuthorizedClient) {
        self.clients.insert(entry.client_id, entry);
    }

    pub fn remove(&mut self, client_id: &NodeId) -> Option<AuthorizedClient> {
        self.clients.remove(client_id)
    }

    pub fn list(&self) -> Vec<&AuthorizedClient> {
        self.clients.values().collect()
    }
}

#[derive(Debug, Clone)]
pub struct ActivePinChallenge {
    pub pin: String,
    pub expires_at: Instant,
    pub expires_unix_secs: u64,
    pub qr_payload: String,
    pub web_qr_payload: Option<String>,
}

/// Snapshot returned to `/admin/api/pin` and Desktop Launcher for countdown & post-consumption UI.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PinStatusSnapshot {
    pub active: bool,
    pub consumed: bool,
    pub pin: Option<String>,
    pub remaining_secs: u64,
    pub total_ttl_secs: u64,
    pub expires_unix_secs: Option<u64>,
    pub qr_payload: Option<String>,
    pub web_qr_payload: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthClaim {
    AlreadyPaired,
    PairingPin(String),
    TailscaleWhoIs,
    UnattendedPassword(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthDecision {
    Accepted {
        newly_paired: bool,
        /// `true` ONLY when the peer matched an existing persistent entry in `TrustStore` (M-3).
        already_paired: bool,
        via: TrustSource,
    },
    PinRequired,
    PinInvalid,
    RateLimited {
        retry_after_secs: u64,
    },
    Rejected(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebPinResult {
    Accepted,
    Invalid,
    RateLimited { retry_after_secs: u64 },
}

/// Manages TOFU 6-digit time-limited PIN pairing (60s TTL + unified TCP/WebRTC brute-force lockout +
/// 5-failure global PIN burn) AND Tailscale LocalAPI `WhoIs` same-account auto-trust (rejecting ACL-tagged nodes).
pub struct PairingManager {
    host_id: NodeId,
    require_pin_always: bool,
    trust_store: TrustStore,
    active_pin: Option<ActivePinChallenge>,
    pub(crate) policy_path: Option<std::path::PathBuf>,
    clients_generation: Option<u64>,
    pin_generation: Option<u64>,
    active_pin_failed_attempts: usize,
    last_pin_consumed: bool,
    rate_limiter: PinRateLimiter,
    global_password_failures: VecDeque<Instant>,
    global_pin_failures: VecDeque<Instant>,
}

impl PairingManager {
    pub fn new(host_id: NodeId, require_pin_always: bool, trust_store: TrustStore) -> Self {
        Self {
            host_id,
            require_pin_always,
            trust_store,
            active_pin: None,
            policy_path: None,
            clients_generation: None,
            pin_generation: None,
            active_pin_failed_attempts: 0,
            last_pin_consumed: false,
            rate_limiter: PinRateLimiter::default(),
            global_password_failures: VecDeque::new(),
            global_pin_failures: VecDeque::new(),
        }
    }

    // The peer daemon can remove a legacy client while this Host keeps running.
    // Hold the shared file lock across refresh + save to avoid resurrecting grants
    // when an unrelated device is updated concurrently.
    pub(crate) fn sync_clients(&mut self) -> Result<Option<std::fs::File>, HostError> {
        let Some(path) = &self.policy_path else {
            return Ok(None);
        };
        let lock = prismlink_plugin_core::acl::lock_store(path.parent().unwrap())
            .map_err(|e| HostError::Config(e.to_string()))?;
        let policy =
            prismlink_plugin_core::DeviceTrustStore::from_toml_str(&std::fs::read_to_string(path)?)
                .map_err(|e| HostError::Config(e.to_string()))?;
        let generation = policy.revocation_generation();
        if self.clients_generation != Some(generation) {
            self.trust_store =
                TrustStore::load_from_path(&path.with_file_name("authorized_clients.toml"))?;
            // A failed legacy file cleanup must not leave usable old grants.
            self.trust_store
                .clients
                .retain(|id, _| !policy.get(id).is_some_and(|r| r.revoked));
            self.clients_generation = Some(generation);
        }
        Ok(Some(lock))
    }

    pub(crate) fn current_client(&mut self, id: &NodeId) -> Option<&AuthorizedClient> {
        let _guard = self.sync_clients().ok()?;
        self.get_client(id)
    }

    pub fn trust_store(&self) -> &TrustStore {
        &self.trust_store
    }

    pub fn require_pin_always(&self) -> bool {
        self.require_pin_always
    }

    pub fn set_require_pin_always(&mut self, require_pin_always: bool) {
        self.require_pin_always = require_pin_always;
    }

    pub(crate) fn record_repaired_client(&mut self, key: &[u8; 32], name: &str) {
        self.trust_store.insert(AuthorizedClient {
            client_id: NodeId::from_ed25519_pubkey(key),
            client_name: name.chars().take(64).collect(),
            ed25519_pubkey_hex: hex_encode_32(key),
            trust_source: TrustSource::PairingPin,
            allow_auto_unlock: false,
            skip_approval: false,
        });
    }

    pub fn revoke_client(&mut self, client_id: &NodeId) -> Option<AuthorizedClient> {
        self.trust_store.remove(client_id)
    }

    pub fn get_client(&self, client_id: &NodeId) -> Option<&AuthorizedClient> {
        self.trust_store.get(client_id)
    }

    pub fn update_client_policy(
        &mut self,
        client_id: &NodeId,
        allow_auto_unlock: Option<bool>,
        skip_approval: Option<bool>,
        client_name: Option<String>,
    ) -> Option<AuthorizedClient> {
        let entry = self.trust_store.get_mut(client_id)?;
        if let Some(v) = allow_auto_unlock {
            entry.allow_auto_unlock = v;
        }
        if let Some(v) = skip_approval {
            entry.skip_approval = v;
        }
        if let Some(name) = client_name {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                entry.client_name = trimmed.chars().take(64).collect();
            }
        }
        Some(entry.clone())
    }

    /// Check shared per-IP brute-force lockout before offloading Argon2id verification.
    pub fn check_rate_limit(&mut self, ip: IpAddr, now: Instant) -> Option<u64> {
        if self.rate_limiter.is_blocked(ip, now) {
            Some(self.rate_limiter.retry_after_secs(ip, now))
        } else {
            None
        }
    }

    pub fn record_auth_failure(&mut self, ip: IpAddr, now: Instant) {
        self.rate_limiter.record_failure(ip, now);
    }

    pub fn record_auth_success(&mut self, ip: IpAddr) {
        self.rate_limiter.record_success(ip);
    }

    /// Undo a single pre-reserved failure timestamp without resetting prior failure history (H-1).
    pub fn rollback_auth_failure(&mut self, ip: IpAddr) {
        self.rate_limiter.rollback_single_failure(ip);
    }

    fn prune_global_password_failures(&mut self, now: Instant) {
        while let Some(&ts) = self.global_password_failures.front() {
            if now.duration_since(ts) > PinRateLimiter::WINDOW {
                self.global_password_failures.pop_front();
            } else {
                break;
            }
        }
    }

    fn prune_global_pin_failures(&mut self, now: Instant) {
        while let Some(&ts) = self.global_pin_failures.front() {
            if now.duration_since(ts) > PinRateLimiter::WINDOW {
                self.global_pin_failures.pop_front();
            } else {
                break;
            }
        }
    }

    fn record_pin_failure(
        &mut self,
        primary_ip: IpAddr,
        secondary_ip: Option<IpAddr>,
        now: Instant,
    ) {
        self.prune_global_pin_failures(now);
        self.rate_limiter.record_failure(primary_ip, now);
        if let Some(sec) = secondary_ip
            && sec != primary_ip
        {
            self.rate_limiter.record_failure(sec, now);
        }
        self.global_pin_failures.push_back(now);
    }

    fn check_pin_rate_limit(
        &mut self,
        primary_ip: IpAddr,
        secondary_ip: Option<IpAddr>,
        now: Instant,
    ) -> Option<u64> {
        self.prune_global_pin_failures(now);
        let mut retry: Option<u64> = None;
        if self.rate_limiter.is_blocked(primary_ip, now) {
            retry = Some(self.rate_limiter.retry_after_secs(primary_ip, now));
        }
        if let Some(sec) = secondary_ip
            && sec != primary_ip
            && self.rate_limiter.is_blocked(sec, now)
        {
            let r = self.rate_limiter.retry_after_secs(sec, now);
            retry = Some(retry.map_or(r, |prev| prev.max(r)));
        }
        if self.global_pin_failures.len() >= MAX_GLOBAL_PASSWORD_FAILURES {
            let r = self
                .global_pin_failures
                .front()
                .map(|oldest| {
                    PinRateLimiter::WINDOW
                        .saturating_sub(now.duration_since(*oldest))
                        .as_secs()
                        .max(1)
                })
                .unwrap_or_else(|| PinRateLimiter::WINDOW.as_secs());
            retry = Some(retry.map_or(r, |prev| prev.max(r)));
        }
        retry
    }

    /// Dual-bucket + host-wide sliding-window rate check for unattended password attempts (H-4).
    /// Enforces `primary_ip` (direct peer IP or relayed client NodeId bucket), optional `secondary_ip`
    /// (relay-reported client source IP), AND the host-wide global password failure cap.
    pub fn check_password_rate_limit(
        &mut self,
        primary_ip: IpAddr,
        secondary_ip: Option<IpAddr>,
        now: Instant,
    ) -> Option<u64> {
        self.prune_global_password_failures(now);
        let mut retry: Option<u64> = None;
        if self.rate_limiter.is_blocked(primary_ip, now) {
            retry = Some(self.rate_limiter.retry_after_secs(primary_ip, now));
        }
        if let Some(sec) = secondary_ip
            && sec != primary_ip
            && self.rate_limiter.is_blocked(sec, now)
        {
            let r = self.rate_limiter.retry_after_secs(sec, now);
            retry = Some(retry.map_or(r, |prev| prev.max(r)));
        }
        if self.global_password_failures.len() >= MAX_GLOBAL_PASSWORD_FAILURES {
            let r = self
                .global_password_failures
                .front()
                .map(|oldest| {
                    PinRateLimiter::WINDOW
                        .saturating_sub(now.duration_since(*oldest))
                        .as_secs()
                        .max(1)
                })
                .unwrap_or_else(|| PinRateLimiter::WINDOW.as_secs());
            retry = Some(retry.map_or(r, |prev| prev.max(r)));
        }
        retry
    }

    /// Reserve one unattended-password verification attempt across primary, secondary, and global windows (H-4).
    pub fn reserve_password_attempt(
        &mut self,
        primary_ip: IpAddr,
        secondary_ip: Option<IpAddr>,
        now: Instant,
    ) {
        self.prune_global_password_failures(now);
        self.rate_limiter.record_failure(primary_ip, now);
        if let Some(sec) = secondary_ip
            && sec != primary_ip
        {
            self.rate_limiter.record_failure(sec, now);
        }
        self.global_password_failures.push_back(now);
    }

    /// Roll back ONLY the pre-reserved attempt (e.g. Argon2id semaphore timeout) without clearing
    /// any prior failure strikes on `primary_ip`, `secondary_ip`, or the global window (H-1 + H-4).
    pub fn rollback_password_attempt(&mut self, primary_ip: IpAddr, secondary_ip: Option<IpAddr>) {
        self.rate_limiter.rollback_single_failure(primary_ip);
        if let Some(sec) = secondary_ip
            && sec != primary_ip
        {
            self.rate_limiter.rollback_single_failure(sec);
        }
        self.global_password_failures.pop_back();
    }

    /// Clear per-peer failure streaks and release this attempt's global reservation after successful auth.
    pub fn record_password_success(&mut self, primary_ip: IpAddr, secondary_ip: Option<IpAddr>) {
        self.rate_limiter.record_success(primary_ip);
        if let Some(sec) = secondary_ip
            && sec != primary_ip
        {
            self.rate_limiter.record_success(sec);
        }
        self.global_password_failures.pop_back();
    }

    /// Generate a fresh one-time 6-digit PIN (60s TTL) + compact QR pairing URI.
    pub fn issue_pin(&mut self, now: Instant) -> ActivePinChallenge {
        self.issue_pin_with_context(now, None, &[], 48989, 48990, None)
    }

    /// Generate a fresh one-time 6-digit PIN (60s TTL) with prioritized candidate addresses (max 4)
    /// and optional Web Quick-Open URL using `#pin=` fragment (never query params).
    pub fn issue_pin_with_context(
        &mut self,
        now: Instant,
        host_name: Option<&str>,
        candidate_addrs: &[IpAddr],
        tcp_port: u16,
        udp_port: u16,
        web_portal_base_url: Option<&str>,
    ) -> ActivePinChallenge {
        let code: u32 = rand::rngs::OsRng.gen_range(0..1_000_000);
        let pin = format!("{code:06}");
        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let expires_unix_secs = now_unix.saturating_add(DEFAULT_PIN_TTL.as_secs());
        let pair_uri = PairUriPayload {
            host_id: self.host_id,
            host_name: host_name.map(str::to_owned),
            addrs: PairUriPayload::prioritize_addrs(candidate_addrs),
            tcp_port,
            udp_port,
            pin: Some(pin.clone()),
            expires_unix_secs: Some(expires_unix_secs),
        };
        let qr_payload = pair_uri.to_uri();
        let web_qr_payload =
            web_portal_base_url.map(|base| format!("{}/#pin={pin}", base.trim_end_matches('/')));

        let challenge = ActivePinChallenge {
            pin,
            expires_at: now + DEFAULT_PIN_TTL,
            expires_unix_secs,
            qr_payload,
            web_qr_payload,
        };
        self.pin_generation = self.current_generation();
        if self.pin_generation.is_none() {
            tracing::warn!(
                policy_path = ?self.policy_path,
                "Cannot read paired_devices.toml generation; issued pairing PIN will remain inactive until policy file is readable"
            );
        }
        self.active_pin = self.pin_generation.map(|_| challenge.clone());
        self.active_pin_failed_attempts = 0;
        self.last_pin_consumed = false;
        challenge
    }

    fn current_generation(&self) -> Option<u64> {
        match &self.policy_path {
            None => Some(0),
            Some(path) => prismlink_plugin_core::DeviceTrustStore::read_generation(path),
        }
    }

    fn expire_revoked_pin(&mut self) {
        if self.active_pin.is_some() && self.pin_generation != self.current_generation() {
            self.invalidate_pin();
        }
    }

    /// Inspect current PIN countdown and single-use consumption state.
    pub fn pin_status(&mut self, now: Instant) -> PinStatusSnapshot {
        self.expire_revoked_pin();
        if let Some(active) = &self.active_pin {
            if now >= active.expires_at {
                self.active_pin = None;
                self.active_pin_failed_attempts = 0;
            } else {
                let remaining_secs = active.expires_at.saturating_duration_since(now).as_secs();
                return PinStatusSnapshot {
                    active: true,
                    consumed: false,
                    pin: Some(active.pin.clone()),
                    remaining_secs,
                    total_ttl_secs: DEFAULT_PIN_TTL.as_secs(),
                    expires_unix_secs: Some(active.expires_unix_secs),
                    qr_payload: Some(active.qr_payload.clone()),
                    web_qr_payload: active.web_qr_payload.clone(),
                };
            }
        }
        PinStatusSnapshot {
            active: false,
            consumed: self.last_pin_consumed,
            pin: None,
            remaining_secs: 0,
            total_ttl_secs: DEFAULT_PIN_TTL.as_secs(),
            expires_unix_secs: None,
            qr_payload: None,
            web_qr_payload: None,
        }
    }

    /// Unified constant-time PIN verification shared by the built-in WebRTC signaling API.
    /// Enforces per-IP sliding-window lockout AND burns the active PIN after 5 total failures (C-1).
    pub fn verify_web_pin_for_ip(
        &mut self,
        now: Instant,
        peer_ip: IpAddr,
        submitted_pin: &str,
    ) -> WebPinResult {
        if self.rate_limiter.is_blocked(peer_ip, now) {
            return WebPinResult::RateLimited {
                retry_after_secs: self.rate_limiter.retry_after_secs(peer_ip, now),
            };
        }
        self.expire_revoked_pin();
        let Some(active) = &self.active_pin else {
            self.rate_limiter.record_failure(peer_ip, now);
            return WebPinResult::Invalid;
        };
        if now > active.expires_at {
            self.active_pin = None;
            self.active_pin_failed_attempts = 0;
            self.rate_limiter.record_failure(peer_ip, now);
            return WebPinResult::Invalid;
        }
        if constant_time_eq_str(submitted_pin.trim(), &active.pin) {
            self.active_pin = None;
            self.active_pin_failed_attempts = 0;
            self.last_pin_consumed = true;
            self.rate_limiter.record_success(peer_ip);
            WebPinResult::Accepted
        } else {
            self.rate_limiter.record_failure(peer_ip, now);
            self.active_pin_failed_attempts += 1;
            if self.active_pin_failed_attempts >= MAX_GLOBAL_PIN_FAILURES {
                // Burn the active PIN immediately after 5 failed guesses across any combination of IPs.
                self.active_pin = None;
                self.active_pin_failed_attempts = 0;
            }
            WebPinResult::Invalid
        }
    }

    /// Backwards-compatible wrapper for local unit tests without explicit peer IP.
    pub fn verify_web_pin(&mut self, now: Instant, submitted_pin: &str) -> bool {
        matches!(
            self.verify_web_pin_for_ip(now, IpAddr::V4(Ipv4Addr::LOCALHOST), submitted_pin),
            WebPinResult::Accepted
        )
    }

    /// Authorize an incoming mutually-authenticated TLS 1.3 peer using default safe policy
    /// (`host_is_tagged = false`, `persist_tailscale_whois = false`).
    pub fn evaluate_client(
        &mut self,
        now: Instant,
        client_pubkey: &[u8; 32],
        client_name: &str,
        claim: &AuthClaim,
        peer_tailscale_whois: Option<&TailscaleWhoIs>,
        host_tailscale_user_id: Option<i64>,
    ) -> AuthDecision {
        self.evaluate_client_with_policy(
            now,
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            client_pubkey,
            client_name,
            claim,
            peer_tailscale_whois,
            host_tailscale_user_id,
            false,
            false,
        )
    }

    /// Full policy-aware authorization for incoming mutually-authenticated TLS 1.3 peers:
    /// - Enforces shared per-IP + global 5-failure PIN burn (`C-1`).
    /// - Rejects Tailscale ACL-tagged nodes (`!whois.is_tagged && !host_is_tagged`, `H-5`).
    /// - Honors user-configurable `persist_tailscale_whois` (default `false` = dynamic per-session).
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_client_with_policy(
        &mut self,
        now: Instant,
        peer_ip: IpAddr,
        client_pubkey: &[u8; 32],
        client_name: &str,
        claim: &AuthClaim,
        peer_tailscale_whois: Option<&TailscaleWhoIs>,
        host_tailscale_user_id: Option<i64>,
        host_is_tagged: bool,
        persist_tailscale_whois: bool,
    ) -> AuthDecision {
        self.evaluate_client_with_policy_and_secondary_ip(
            now,
            peer_ip,
            None,
            client_pubkey,
            client_name,
            claim,
            peer_tailscale_whois,
            host_tailscale_user_id,
            host_is_tagged,
            persist_tailscale_whois,
        )
    }

    /// Dual-bucket policy-aware authorization enforcing PIN rate limits against both `peer_ip`
    /// (direct IP or relayed client NodeId bucket) and optional `secondary_ip` (relay-reported
    /// client IP) plus a host-wide PIN failure window (H-5).
    #[allow(clippy::too_many_arguments)]
    pub fn evaluate_client_with_policy_and_secondary_ip(
        &mut self,
        now: Instant,
        peer_ip: IpAddr,
        secondary_ip: Option<IpAddr>,
        client_pubkey: &[u8; 32],
        client_name: &str,
        claim: &AuthClaim,
        peer_tailscale_whois: Option<&TailscaleWhoIs>,
        host_tailscale_user_id: Option<i64>,
        host_is_tagged: bool,
        persist_tailscale_whois: bool,
    ) -> AuthDecision {
        let client_id = NodeId::from_ed25519_pubkey(client_pubkey);

        // 1. Already in persistent TrustStore -> immediate accept.
        if self.trust_store.is_authorized(&client_id, client_pubkey) {
            let via = self
                .trust_store
                .clients
                .get(&client_id)
                .map(|c| c.trust_source)
                .unwrap_or(TrustSource::PreProvisioned);
            return AuthDecision::Accepted {
                newly_paired: false,
                already_paired: true,
                via,
            };
        }

        // 2. Same Tailscale user (strictly non-shared AND non-tagged on BOTH host & peer!)
        //    auto-trust via LocalAPI WhoIs (enabled unless require_pin_always).
        if !self.require_pin_always
            && !host_is_tagged
            && let (Some(whois), Some(host_uid)) = (peer_tailscale_whois, host_tailscale_user_id)
            && !whois.is_shared_in
            && !whois.is_tagged
            && whois.user_id != 0
            && whois.user_id == host_uid
        {
            if persist_tailscale_whois {
                self.trust_store.insert(AuthorizedClient {
                    client_id,
                    client_name: client_name.to_owned(),
                    ed25519_pubkey_hex: hex_encode_32(client_pubkey),
                    trust_source: TrustSource::TailscaleWhoIs,
                    allow_auto_unlock: false,
                    skip_approval: true,
                });
            }
            return AuthDecision::Accepted {
                newly_paired: persist_tailscale_whois,
                already_paired: false,
                via: TrustSource::TailscaleWhoIs,
            };
        }

        // 3. One-time 6-digit PIN verification (TOFU) with unified dual-bucket rate limiting & 5-failure burn.
        match claim {
            AuthClaim::PairingPin(submitted_pin) => {
                match self.consume_native_pin(now, peer_ip, secondary_ip, submitted_pin) {
                    accepted @ AuthDecision::Accepted { .. } => {
                        self.trust_store.insert(AuthorizedClient {
                            client_id,
                            client_name: client_name.to_owned(),
                            ed25519_pubkey_hex: hex_encode_32(client_pubkey),
                            trust_source: TrustSource::PairingPin,
                            allow_auto_unlock: false,
                            skip_approval: true,
                        });
                        accepted
                    }
                    other => other,
                }
            }
            AuthClaim::AlreadyPaired
            | AuthClaim::TailscaleWhoIs
            | AuthClaim::UnattendedPassword(_) => AuthDecision::PinRequired,
        }
    }

    // Consume a fresh PIN without granting trust while the operator is still deciding.
    pub(crate) fn consume_native_pin(
        &mut self,
        now: Instant,
        peer_ip: IpAddr,
        secondary_ip: Option<IpAddr>,
        submitted_pin: &str,
    ) -> AuthDecision {
        if let Some(retry_after_secs) = self.check_pin_rate_limit(peer_ip, secondary_ip, now) {
            return AuthDecision::RateLimited { retry_after_secs };
        }
        self.expire_revoked_pin();
        let Some(active) = &self.active_pin else {
            self.record_pin_failure(peer_ip, secondary_ip, now);
            return AuthDecision::PinRequired;
        };
        if now > active.expires_at {
            self.active_pin = None;
            self.active_pin_failed_attempts = 0;
            self.record_pin_failure(peer_ip, secondary_ip, now);
            return AuthDecision::PinInvalid;
        }
        if constant_time_eq_str(submitted_pin.trim(), &active.pin) {
            // Consume one-time PIN immediately
            self.active_pin = None;
            self.active_pin_failed_attempts = 0;
            self.last_pin_consumed = true;
            self.rate_limiter.record_success(peer_ip);
            if let Some(sec) = secondary_ip
                && sec != peer_ip
            {
                self.rate_limiter.record_success(sec);
            }
            AuthDecision::Accepted {
                newly_paired: true,
                already_paired: false,
                via: TrustSource::PairingPin,
            }
        } else {
            self.record_pin_failure(peer_ip, secondary_ip, now);
            self.active_pin_failed_attempts += 1;
            if self.active_pin_failed_attempts >= MAX_GLOBAL_PIN_FAILURES {
                self.active_pin = None;
                self.active_pin_failed_attempts = 0;
            }
            AuthDecision::PinInvalid
        }
    }
    pub(crate) fn begin_native_pake(
        &mut self,
        now: Instant,
        peer_ip: IpAddr,
        secondary_ip: Option<IpAddr>,
    ) -> Result<String, AuthDecision> {
        if let Some(retry_after_secs) = self.check_pin_rate_limit(peer_ip, secondary_ip, now) {
            return Err(AuthDecision::RateLimited { retry_after_secs });
        }
        self.expire_revoked_pin();
        let Some(active) = &self.active_pin else {
            self.record_pin_failure(peer_ip, secondary_ip, now);
            return Err(AuthDecision::PinRequired);
        };
        if now > active.expires_at {
            self.active_pin = None;
            self.active_pin_failed_attempts = 0;
            self.record_pin_failure(peer_ip, secondary_ip, now);
            return Err(AuthDecision::PinInvalid);
        }
        Ok(active.pin.clone())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn complete_native_pake(
        &mut self,
        now: Instant,
        peer_ip: IpAddr,
        secondary_ip: Option<IpAddr>,
        expected_pin: &str,
        client_pubkey: &[u8; 32],
        client_name: &str,
        persist_trust: bool,
    ) -> AuthDecision {
        self.expire_revoked_pin();
        let Some(active) = &self.active_pin else {
            return AuthDecision::PinInvalid;
        };
        if now > active.expires_at || !constant_time_eq_str(expected_pin, &active.pin) {
            return AuthDecision::PinInvalid;
        }
        self.active_pin = None;
        self.active_pin_failed_attempts = 0;
        self.last_pin_consumed = true;
        self.rate_limiter.record_success(peer_ip);
        if let Some(sec) = secondary_ip
            && sec != peer_ip
        {
            self.rate_limiter.record_success(sec);
        }
        if persist_trust {
            let client_id = NodeId::from_ed25519_pubkey(client_pubkey);
            self.trust_store.insert(AuthorizedClient {
                client_id,
                client_name: client_name.to_owned(),
                ed25519_pubkey_hex: hex_encode_32(client_pubkey),
                trust_source: TrustSource::PairingPin,
                allow_auto_unlock: false,
                skip_approval: true,
            });
        }
        AuthDecision::Accepted {
            newly_paired: persist_trust,
            already_paired: false,
            via: TrustSource::PairingPin,
        }
    }

    pub(crate) fn fail_native_pake(
        &mut self,
        now: Instant,
        peer_ip: IpAddr,
        secondary_ip: Option<IpAddr>,
    ) -> AuthDecision {
        self.record_pin_failure(peer_ip, secondary_ip, now);
        self.active_pin_failed_attempts += 1;
        if self.active_pin_failed_attempts >= MAX_GLOBAL_PIN_FAILURES {
            self.active_pin = None;
            self.active_pin_failed_attempts = 0;
        }
        AuthDecision::PinInvalid
    }

    pub(crate) fn invalidate_pin(&mut self) {
        self.active_pin = None;
        self.active_pin_failed_attempts = 0;
    }
}

pub fn hex_encode_32(bytes: &[u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

#[inline(never)]
pub(crate) fn constant_time_eq_str(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    let max_len = ab.len().max(bb.len());
    // Keep full `usize` length XOR (never truncate `as u8`, which aliases mod-256 lengths, R2-M10).
    let mut diff: usize = ab.len() ^ bb.len();
    for i in 0..max_len {
        let x = ab.get(i).copied().unwrap_or(0);
        let y = bb.get(i).copied().unwrap_or(0);
        diff |= usize::from(std::hint::black_box(x ^ y));
    }
    std::hint::black_box(diff) == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[test]
    fn relayed_pin_rate_limit_dual_bucket_blocks_rotating_node_ids_and_tracks_secondary_ip() {
        let host_id = NodeId::from_ed25519_pubkey(&[0x11u8; 32]);
        let mut mgr = PairingManager::new(host_id, true, TrustStore::new());
        let now = Instant::now();
        let _active = mgr.issue_pin(now);

        let relay_client_ip = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 99));
        let mut got_rate_limited = false;
        // Simulate an attacker rotating Ed25519 keys (different primary pseudo-IP per attempt)
        // behind the SAME relay-reported client IP (secondary_ip) -> must hit rate limit!
        for i in 0..8u8 {
            let mut pk = [0xA0u8; 32];
            pk[0] = i;
            let primary_pseudo_ip = IpAddr::V4(Ipv4Addr::new(10, 0, 0, i + 1));
            let decision = mgr.evaluate_client_with_policy_and_secondary_ip(
                now,
                primary_pseudo_ip,
                Some(relay_client_ip),
                &pk,
                "rotating-attacker",
                &AuthClaim::PairingPin("000000".to_owned()),
                None,
                None,
                false,
                false,
            );
            if matches!(decision, AuthDecision::RateLimited { .. }) {
                got_rate_limited = true;
                break;
            }
        }
        assert!(
            got_rate_limited,
            "rotating NodeIds behind the same secondary_ip must trigger PIN rate limit"
        );
    }
}
