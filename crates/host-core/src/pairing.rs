use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use prismlink_net::TailscaleWhoIs;
use prismlink_protocol::{NodeId, PairUriPayload};
use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::HostError;

pub const DEFAULT_PIN_TTL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthorizedClient {
    pub client_id: NodeId,
    pub client_name: String,
    /// Hex-encoded 32-byte Ed25519 verifying key.
    pub ed25519_pubkey_hex: String,
    pub trust_source: TrustSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrustSource {
    PairingPin,
    TailscaleWhoIs,
    PreProvisioned,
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
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let data = self.to_toml_string()?;
        std::fs::write(path, data)?;
        Ok(())
    }

    pub fn is_authorized(&self, client_id: &NodeId, pubkey: &[u8; 32]) -> bool {
        let expected_hex = hex_encode_32(pubkey);
        self.clients
            .get(client_id)
            .is_some_and(|c| c.ed25519_pubkey_hex.eq_ignore_ascii_case(&expected_hex))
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthDecision {
    Accepted {
        newly_paired: bool,
        via: TrustSource,
    },
    PinRequired,
    PinInvalid,
    Rejected(String),
}

/// Manages TOFU 6-digit time-limited PIN pairing (60s TTL + QR code payload) AND
/// default-enabled Tailscale LocalAPI `WhoIs` same-account auto-trust.
pub struct PairingManager {
    host_id: NodeId,
    require_pin_always: bool,
    trust_store: TrustStore,
    active_pin: Option<ActivePinChallenge>,
    last_pin_consumed: bool,
}

impl PairingManager {
    pub fn new(host_id: NodeId, require_pin_always: bool, trust_store: TrustStore) -> Self {
        Self {
            host_id,
            require_pin_always,
            trust_store,
            active_pin: None,
            last_pin_consumed: false,
        }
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

    pub fn revoke_client(&mut self, client_id: &NodeId) -> Option<AuthorizedClient> {
        self.trust_store.remove(client_id)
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
        let code: u32 = rand::thread_rng().gen_range(0..1_000_000);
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
        self.active_pin = Some(challenge.clone());
        self.last_pin_consumed = false;
        challenge
    }

    /// Inspect current PIN countdown and single-use consumption state.
    pub fn pin_status(&mut self, now: Instant) -> PinStatusSnapshot {
        if let Some(active) = &self.active_pin {
            if now >= active.expires_at {
                self.active_pin = None;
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

    /// Constant-time verification of a 6-digit pairing PIN for the built-in WebRTC signaling API.
    /// Consumes the one-time PIN immediately upon success and rejects expired PINs.
    pub fn verify_web_pin(&mut self, now: Instant, submitted_pin: &str) -> bool {
        let Some(active) = &self.active_pin else {
            return false;
        };
        if now > active.expires_at {
            self.active_pin = None;
            return false;
        }
        if constant_time_eq_str(submitted_pin.trim(), &active.pin) {
            self.active_pin = None;
            self.last_pin_consumed = true;
            true
        } else {
            false
        }
    }

    /// Authorize an incoming mutually-authenticated TLS 1.3 peer (whose Ed25519 key was already
    /// cryptographically proven during the TLS 1.3 handshake!).
    pub fn evaluate_client(
        &mut self,
        now: Instant,
        client_pubkey: &[u8; 32],
        client_name: &str,
        claim: &AuthClaim,
        peer_tailscale_whois: Option<&TailscaleWhoIs>,
        host_tailscale_user_id: Option<i64>,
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
                via,
            };
        }

        // 2. Same Tailscale user (non-shared node) auto-trust via LocalAPI WhoIs (enabled unless require_pin_always).
        if !self.require_pin_always
            && let (Some(whois), Some(host_uid)) = (peer_tailscale_whois, host_tailscale_user_id)
            && !whois.is_shared_in
            && whois.user_id != 0
            && whois.user_id == host_uid
        {
            self.trust_store.insert(AuthorizedClient {
                client_id,
                client_name: client_name.to_owned(),
                ed25519_pubkey_hex: hex_encode_32(client_pubkey),
                trust_source: TrustSource::TailscaleWhoIs,
            });
            return AuthDecision::Accepted {
                newly_paired: true,
                via: TrustSource::TailscaleWhoIs,
            };
        }

        // 3. One-time 6-digit PIN verification (TOFU).
        match claim {
            AuthClaim::PairingPin(submitted_pin) => {
                let Some(active) = &self.active_pin else {
                    return AuthDecision::PinRequired;
                };
                if now > active.expires_at {
                    self.active_pin = None;
                    return AuthDecision::PinInvalid;
                }
                if constant_time_eq_str(submitted_pin, &active.pin) {
                    // Consume one-time PIN immediately
                    self.active_pin = None;
                    self.last_pin_consumed = true;
                    self.trust_store.insert(AuthorizedClient {
                        client_id,
                        client_name: client_name.to_owned(),
                        ed25519_pubkey_hex: hex_encode_32(client_pubkey),
                        trust_source: TrustSource::PairingPin,
                    });
                    AuthDecision::Accepted {
                        newly_paired: true,
                        via: TrustSource::PairingPin,
                    }
                } else {
                    AuthDecision::PinInvalid
                }
            }
            AuthClaim::AlreadyPaired | AuthClaim::TailscaleWhoIs => AuthDecision::PinRequired,
        }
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
