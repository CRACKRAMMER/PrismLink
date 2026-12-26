//! Unified Ed25519 Device Trust Store (`paired_devices.toml`), Per-Peer ACL decoupling
//! pairing trust from collaboration & remote-control privileges, and automatic migration
//! from PrismLink v0.2.x (`host_identity.key`, `authorized_clients.toml`, `known_hosts.toml`).

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use prismlink_protocol::proto::{IncomingRemotePolicyProto, PerPeerAclProto};
use prismlink_protocol::{DeviceId, IdentityKeypair};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::PluginError;

/// Three-tier incoming remote-control authorization policy per paired device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum IncomingRemotePolicy {
    /// Reject all incoming remote-control requests from this peer (collaboration still works).
    Deny,
    /// Prompt the local user before starting a remote-control media session (secure default).
    #[default]
    Ask,
    /// Allow unattended direct remote control without prompting.
    Unattended,
}

impl From<IncomingRemotePolicy> for IncomingRemotePolicyProto {
    fn from(v: IncomingRemotePolicy) -> Self {
        match v {
            IncomingRemotePolicy::Deny => Self::IncomingRemotePolicyDeny,
            IncomingRemotePolicy::Ask => Self::IncomingRemotePolicyAsk,
            IncomingRemotePolicy::Unattended => Self::IncomingRemotePolicyUnattended,
        }
    }
}

impl From<IncomingRemotePolicyProto> for IncomingRemotePolicy {
    fn from(v: IncomingRemotePolicyProto) -> Self {
        match v {
            IncomingRemotePolicyProto::IncomingRemotePolicyDeny => Self::Deny,
            IncomingRemotePolicyProto::IncomingRemotePolicyUnattended => Self::Unattended,
            IncomingRemotePolicyProto::IncomingRemotePolicyAsk
            | IncomingRemotePolicyProto::IncomingRemotePolicyUnspecified => Self::Ask,
        }
    }
}

fn default_true() -> bool {
    true
}

fn default_lan_auto_fetch_mb() -> u32 {
    4
}

/// Fine-grained per-peer collaboration & remote-control authorization matrix.
///
/// Decouples device pairing from privilege escalation:
/// - New peers get telemetry, media and file offers. Sharing private content requires explicit consent.
/// - P1 extensions (`touchpad`, `remote_fs`, `remote_commands`) default to `false` (explicit opt-in).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PerPeerAcl {
    #[serde(default = "default_true")]
    pub allow_telemetry: bool,
    #[serde(default = "default_true")]
    pub allow_clipboard: bool,
    /// When true, incoming clipboard entries stay in PrismLink's in-app history stream
    /// without overwriting the OS system clipboard (useful for Android / Do-Not-Disturb).
    #[serde(default)]
    pub clipboard_in_app_only: bool,
    /// On direct LAN links, images smaller than this MiB cap auto-fetch to system clipboard.
    #[serde(default = "default_lan_auto_fetch_mb")]
    pub clipboard_auto_fetch_lan_mb: u32,
    #[serde(default = "default_true")]
    pub allow_file_share: bool,
    #[serde(default)]
    pub allow_notifications: bool,
    #[serde(default = "default_true")]
    pub allow_media_control: bool,
    /// P1 extension: virtual touchpad/keyboard/presenter without starting media stream.
    #[serde(default)]
    pub allow_touchpad: bool,
    /// P1 extension: Remote FS browse & edit over parallel bulk stream.
    #[serde(default)]
    pub allow_remote_fs: bool,
    /// P1 extension: locally whitelisted remote commands.
    #[serde(default)]
    pub allow_remote_commands: bool,
    /// Incoming remote-control authorization tier (default `Ask`).
    #[serde(default)]
    pub incoming_remote_control: IncomingRemotePolicy,
    /// Local, directional decisions. A scene-specific grant never overrides a block.
    #[serde(default)]
    pub rules: BTreeMap<String, bool>,
    #[serde(default)]
    pub migration_review: bool,
}

impl Default for PerPeerAcl {
    fn default() -> Self {
        Self {
            allow_telemetry: true,
            allow_clipboard: true,
            clipboard_in_app_only: false,
            clipboard_auto_fetch_lan_mb: default_lan_auto_fetch_mb(),
            allow_file_share: true,
            allow_notifications: false,
            allow_media_control: true,
            allow_touchpad: false,
            allow_remote_fs: false,
            allow_remote_commands: false,
            incoming_remote_control: IncomingRemotePolicy::Ask,
            rules: BTreeMap::new(),
            migration_review: false,
        }
    }
}

impl PerPeerAcl {
    /// Fail-closed deny-all policy used when tearing down or blocking a peer's access.
    pub fn deny_all() -> Self {
        let mut rules = BTreeMap::new();
        for feature in ["clipboard", "files", "notifications", "media", "remote"] {
            rules.insert(format!("block.{feature}"), true);
        }
        Self {
            allow_telemetry: false,
            allow_clipboard: false,
            clipboard_in_app_only: true,
            clipboard_auto_fetch_lan_mb: 0,
            allow_file_share: false,
            allow_notifications: false,
            allow_media_control: false,
            allow_touchpad: false,
            allow_remote_fs: false,
            allow_remote_commands: false,
            incoming_remote_control: IncomingRemotePolicy::Deny,
            rules,
            migration_review: false,
        }
    }
    pub fn to_proto(&self) -> PerPeerAclProto {
        PerPeerAclProto {
            rules: self.rules.clone().into_iter().collect(),
            allow_telemetry: self.allow_telemetry,
            allow_clipboard: self.allow_clipboard,
            clipboard_in_app_only: self.clipboard_in_app_only,
            clipboard_auto_fetch_lan_mb: self.clipboard_auto_fetch_lan_mb,
            allow_file_share: self.allow_file_share,
            allow_notifications: self.allow_notifications,
            allow_media_control: self.allow_media_control,
            allow_touchpad: self.allow_touchpad,
            allow_remote_fs: self.allow_remote_fs,
            allow_remote_commands: self.allow_remote_commands,
            incoming_remote_control: IncomingRemotePolicyProto::from(self.incoming_remote_control)
                as i32,
        }
    }

    pub fn from_proto(proto: &PerPeerAclProto) -> Self {
        let policy = IncomingRemotePolicyProto::try_from(proto.incoming_remote_control)
            .unwrap_or(IncomingRemotePolicyProto::IncomingRemotePolicyAsk);
        Self {
            rules: proto.rules.clone().into_iter().collect(),
            migration_review: false,
            allow_telemetry: proto.allow_telemetry,
            allow_clipboard: proto.allow_clipboard,
            clipboard_in_app_only: proto.clipboard_in_app_only,
            clipboard_auto_fetch_lan_mb: proto.clipboard_auto_fetch_lan_mb.min(64),
            allow_file_share: proto.allow_file_share,
            allow_notifications: proto.allow_notifications,
            allow_media_control: proto.allow_media_control,
            allow_touchpad: proto.allow_touchpad,
            allow_remote_fs: proto.allow_remote_fs,
            allow_remote_commands: proto.allow_remote_commands,
            incoming_remote_control: IncomingRemotePolicy::from(policy),
        }
    }

    /// Canonical incoming remote-control policy after enforcing cross-scene `block.remote`.
    pub fn effective_incoming_remote_policy(&self) -> IncomingRemotePolicy {
        if self.blocked("remote") {
            IncomingRemotePolicy::Deny
        } else {
            self.incoming_remote_control
        }
    }

    /// Whether remote-session clipboard is permitted (ignoring incoming remote policy, for outgoing sessions).
    pub fn allows_outgoing_remote_clipboard(&self) -> bool {
        self.allows_plugin("core.clipboard")
            && self.rules.get("remote.clipboard").copied().unwrap_or(true)
            && self.permits("clipboard.send.text")
            && self.permits("clipboard.receive.text")
            && self.permits("clipboard.send.image")
            && self.permits("clipboard.receive.image")
    }

    /// Whether remote-session file transfer is permitted (ignoring incoming remote policy, for outgoing sessions).
    pub fn allows_outgoing_remote_files(&self) -> bool {
        self.allows_plugin("core.fileshare")
            && self.rules.get("remote.files").copied().unwrap_or(true)
            && self.permits("files.send.file")
            && self.permits("files.receive.file")
    }

    pub fn permits(&self, key: &str) -> bool {
        let scope = key.split('.').next().unwrap_or_default();
        let allowed = match scope {
            "remote" => {
                if self.effective_incoming_remote_policy() == IncomingRemotePolicy::Deny {
                    return false;
                }
                if self.rules.get(key) == Some(&false) {
                    return false;
                }
                match key {
                    // Keyboard/mouse and gamepad are enabled by default during remote control
                    // unless explicitly denied by a persisted or migrated rule.
                    "remote.input" | "remote.gamepad" | "remote.power" => {
                        return self.rules.get(key).copied().unwrap_or(true);
                    }
                    // Clipboard and file transfer follow the unified collaboration ACL while
                    // still honoring any explicit historical `remote.* = false` or directional denial.
                    "remote.clipboard" => return self.allows_outgoing_remote_clipboard(),
                    "remote.files" => return self.allows_outgoing_remote_files(),
                    _ => return false,
                }
            }
            "media" => self.allow_media_control,
            "clipboard" => self.allow_clipboard && !self.blocked(scope),
            "files" => self.allow_file_share && !self.blocked(scope),
            "notifications" => self.allow_notifications,
            "telemetry" => self.allow_telemetry,
            _ => false,
        };
        allowed && !self.blocked(scope) && self.rules.get(key).copied().unwrap_or(true)
    }

    pub fn option(&self, key: &str) -> bool {
        self.rules.get(key) == Some(&true)
    }
    pub fn setting(&self, prefix: &str) -> Option<&str> {
        self.rules.iter().find_map(|(key, value)| {
            if *value {
                key.strip_prefix(prefix)
            } else {
                None
            }
        })
    }
    pub fn accepts_app(&self, package: &str) -> bool {
        !self.option(&format!("notifications.block.{package}"))
    }
    pub fn blocked(&self, feature: &str) -> bool {
        self.rules
            .get(&format!("block.{feature}"))
            .copied()
            .unwrap_or(false)
    }

    fn legacy() -> Self {
        Self {
            allow_clipboard: false,
            migration_review: true,
            ..Self::default()
        }
    }

    pub fn allows_plugin(&self, plugin_id: &str) -> bool {
        match plugin_id {
            "core.telemetry" => self.allow_telemetry,
            "core.clipboard" => self.allow_clipboard && !self.blocked("clipboard"),
            "core.fileshare" => self.allow_file_share && !self.blocked("files"),
            "core.notification" => self.allow_notifications && !self.blocked("notifications"),
            "core.media" => self.allow_media_control && !self.blocked("media"),
            "ext.touchpad" => self.allow_touchpad,
            "ext.remotefs" => self.allow_remote_fs,
            "ext.commands" => self.allow_remote_commands,
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedDeviceRecord {
    pub device_id: DeviceId,
    /// Hex-encoded 32-byte Ed25519 verifying key (empty only for legacy known_hosts awaiting first v2 handshake).
    #[serde(default)]
    pub ed25519_pubkey_hex: String,
    pub display_name: String,
    /// User-defined local alias that is never overwritten by remote handshakes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_alias: Option<String>,
    #[serde(default)]
    pub platform_os: String,
    #[serde(default)]
    pub paired_at_unix: u64,
    #[serde(default)]
    pub last_seen_unix: u64,
    #[serde(default)]
    pub revoked: bool,
    #[serde(default)]
    pub trust_source: String,
    #[serde(default)]
    pub addresses: Vec<String>,
    #[serde(default)]
    pub tcp_port: u16,
    #[serde(default)]
    pub acl: PerPeerAcl,
}

impl PairedDeviceRecord {
    /// Preferred UI display name: local `custom_alias` when set, otherwise remote `display_name`.
    pub fn effective_name(&self) -> &str {
        self.custom_alias
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.display_name)
    }

    /// Update or clear the user-defined local alias (sanitized, capped at 64 chars).
    pub fn set_custom_alias(&mut self, alias: Option<String>) {
        self.custom_alias = alias.and_then(|raw| {
            let cleaned: String = raw
                .chars()
                .filter(|c| !c.is_control())
                .collect::<String>()
                .trim()
                .chars()
                .take(64)
                .collect();
            (!cleaned.is_empty()).then_some(cleaned)
        });
    }

    /// Promote `ip` to the front of `addresses` while keeping up to 8 deduplicated fallback IPs.
    pub fn merge_address(&mut self, ip: IpAddr) {
        let canonical = ip.to_canonical().to_string();
        self.addresses.retain(|existing| existing != &canonical);
        self.addresses.insert(0, canonical);
        self.addresses.truncate(8);
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PairedDevicesFile {
    #[serde(default)]
    revocation_generation: u64,
    #[serde(default = "default_schema_v2")]
    schema_version: u32,
    #[serde(default)]
    devices: Vec<PairedDeviceRecord>,
}

fn default_schema_v2() -> u32 {
    2
}

/// Persistent unified peer trust store (`paired_devices.toml`).
#[derive(Debug, Clone, Default)]
pub struct DeviceTrustStore {
    revocation_generation: u64,
    devices: BTreeMap<DeviceId, PairedDeviceRecord>,
}

impl DeviceTrustStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load_from_path(path: &Path) -> Result<Self, PluginError> {
        if !path.try_exists()? {
            return Ok(Self::new());
        }
        let raw = fs::read_to_string(path)?;
        Self::from_toml_str(&raw)
    }

    pub fn from_toml_str(raw: &str) -> Result<Self, PluginError> {
        let raw_val: toml::Value = toml::from_str(raw)
            .map_err(|e| PluginError::Config(format!("invalid paired_devices.toml: {e}")))?;
        let parsed: PairedDevicesFile = toml::from_str(raw)
            .map_err(|e| PluginError::Config(format!("invalid paired_devices.toml: {e}")))?;
        let mut devices = BTreeMap::new();
        if parsed.schema_version > 4 {
            return Err(PluginError::Config(
                "unsupported paired device schema".into(),
            ));
        }
        let raw_devices = raw_val.get("devices").and_then(|v| v.as_array());
        for (idx, mut rec) in parsed.devices.into_iter().enumerate() {
            let has_allow_clipboard = raw_devices
                .and_then(|arr| arr.get(idx))
                .and_then(|d| d.get("acl"))
                .and_then(|a| a.as_table())
                .is_some_and(|t| t.contains_key("allow_clipboard"));
            if !has_allow_clipboard {
                // Omitted `allow_clipboard` in v2/v3 meant `false` (`#[serde(default)]`);
                // in partial/hand-edited v4 records, also fail closed rather than widening.
                rec.acl.allow_clipboard = false;
                if !rec.revoked && !rec.acl.blocked("clipboard") {
                    rec.acl.migration_review = true;
                }
            }
            if parsed.schema_version < 3 {
                // v2 auto-enabled notifications and copied skip_approval even for PIN pairing.
                // Neither proves explicit user consent; fail closed across clipboard and remote sub-caps.
                rec.acl.allow_clipboard = false;
                rec.acl.allow_notifications = false;
                rec.acl.rules.clear();
                for legacy_key in [
                    "remote.clipboard",
                    "remote.files",
                    "remote.power",
                    "remote.gamepad",
                ] {
                    rec.acl.rules.insert(legacy_key.to_owned(), false);
                }
                if rec.acl.incoming_remote_control == IncomingRemotePolicy::Unattended
                    && rec.trust_source == "migrated_v02_authorized_client"
                {
                    rec.acl.incoming_remote_control = IncomingRemotePolicy::Ask;
                }
                rec.acl.migration_review = !rec.revoked;
            } else if parsed.schema_version == 3 {
                // v3 -> v4: NEVER widen prior denials or ungranted v3 default-off capabilities.
                // New pairings get v4 defaults via `PerPeerAcl::default()`, while existing v3 peers
                // keep `allow_clipboard = false` disabled (entering `migration_review` if not blocked)
                // and materialize absent/false `remote.*` rules as explicit `false`.
                if rec.acl.blocked("clipboard") {
                    rec.acl.allow_clipboard = false;
                } else if !rec.revoked && !rec.acl.allow_clipboard {
                    rec.acl.migration_review = true;
                }
                for legacy_key in [
                    "remote.clipboard",
                    "remote.files",
                    "remote.power",
                    "remote.gamepad",
                ] {
                    if rec.acl.rules.get(legacy_key) == Some(&true) {
                        // Explicitly granted in v3 -> prune redundant `true` under v4 default-on.
                        rec.acl.rules.remove(legacy_key);
                    } else {
                        // Absent or `false` in v3 meant denied -> preserve denial explicitly in v4.
                        rec.acl.rules.insert(legacy_key.to_owned(), false);
                    }
                }
            }
            if rec.tcp_port == 0 {
                rec.tcp_port = 48990;
            }
            devices.insert(rec.device_id, rec);
        }
        Ok(Self {
            devices,
            revocation_generation: parsed.revocation_generation,
        })
    }

    pub fn to_toml_string(&self) -> Result<String, PluginError> {
        let file = PairedDevicesFile {
            revocation_generation: self.revocation_generation,
            schema_version: 4,
            devices: self.devices.values().cloned().collect(),
        };
        toml::to_string_pretty(&file).map_err(|e| {
            PluginError::Config(format!("failed to serialize paired_devices.toml: {e}"))
        })
    }

    pub fn save_to_path(&self, path: &Path) -> Result<(), PluginError> {
        let data = self.to_toml_string()?;
        // Verify serialized output parses back cleanly before replacing the on-disk trust store.
        Self::from_toml_str(&data)?;
        atomic_write_secret_file(path, data.as_bytes())
    }

    pub fn upsert(&mut self, record: PairedDeviceRecord) {
        self.devices.insert(record.device_id, record);
    }

    pub fn get(&self, device_id: &DeviceId) -> Option<&PairedDeviceRecord> {
        self.devices.get(device_id)
    }

    pub fn get_mut(&mut self, device_id: &DeviceId) -> Option<&mut PairedDeviceRecord> {
        self.devices.get_mut(device_id)
    }

    pub fn list(&self) -> Vec<&PairedDeviceRecord> {
        self.devices.values().collect()
    }

    pub fn list_active(&self) -> Vec<&PairedDeviceRecord> {
        self.devices.values().filter(|d| !d.revoked).collect()
    }

    /// Check whether `device_id` + `ed25519_pubkey` is currently trusted and not revoked.
    pub fn is_trusted(&self, device_id: &DeviceId, ed25519_pubkey: &[u8; 32]) -> bool {
        let Some(rec) = self.devices.get(device_id) else {
            return false;
        };
        if rec.revoked {
            return false;
        }
        // Verify that DeviceId itself matches BLAKE3(pubkey)[0..16]
        if DeviceId::from_ed25519_pubkey(ed25519_pubkey) != *device_id {
            return false;
        }
        if rec.ed25519_pubkey_hex.is_empty() {
            // Migrated from legacy known_hosts (which only stored NodeId, not pubkey);
            // NodeId is already a 128-bit BLAKE3 binding to ed25519_pubkey.
            return true;
        }
        rec.ed25519_pubkey_hex
            .eq_ignore_ascii_case(&hex_encode_32(ed25519_pubkey))
    }

    /// Check whether `device_id` + `ed25519_pubkey` is trusted for collaboration control/bulk auth.
    /// Rejects legacy address-only `migrated_v02_known_host` entries and empty pubkeys so unpaired
    /// hosts from `known_hosts.toml` must complete explicit PIN pairing before authenticating.
    pub fn is_trusted_for_collaboration(
        &self,
        device_id: &DeviceId,
        ed25519_pubkey: &[u8; 32],
    ) -> bool {
        self.is_trusted(device_id, ed25519_pubkey)
            && self.devices.get(device_id).is_some_and(|rec| {
                !rec.ed25519_pubkey_hex.is_empty() && rec.trust_source != "migrated_v02_known_host"
            })
    }

    pub fn update_acl(
        &mut self,
        device_id: &DeviceId,
        acl: PerPeerAcl,
    ) -> Option<PairedDeviceRecord> {
        let rec = self.devices.get_mut(device_id)?;
        rec.acl = acl;
        Some(rec.clone())
    }

    pub fn set_custom_alias(
        &mut self,
        device_id: &DeviceId,
        alias: Option<String>,
    ) -> Option<PairedDeviceRecord> {
        let rec = self.devices.get_mut(device_id)?;
        rec.set_custom_alias(alias);
        Some(rec.clone())
    }

    /// Every outstanding invitation (native, Web and collaboration) predating
    /// a revocation expires, even when the change came from a different process.
    pub fn revocation_generation(&self) -> u64 {
        self.revocation_generation
    }

    pub fn read_generation(path: &Path) -> Option<u64> {
        let raw = std::fs::read_to_string(path).ok()?;
        Self::from_toml_str(&raw)
            .ok()
            .map(|s| s.revocation_generation)
    }

    pub fn revoke(&mut self, device_id: &DeviceId) -> Option<PairedDeviceRecord> {
        let rec = self.devices.get_mut(device_id)?;
        self.revocation_generation = self.revocation_generation.saturating_add(1);
        rec.revoked = true;
        Some(rec.clone())
    }

    pub fn remove(&mut self, device_id: &DeviceId) -> Option<PairedDeviceRecord> {
        self.devices.remove(device_id)
    }
}

/// Summary report returned by `migrate_v02_config_dir`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MigrationReport {
    pub identity_migrated_from_host_key: bool,
    pub imported_authorized_clients: usize,
    pub imported_known_hosts: usize,
    pub device_identity_path: PathBuf,
    pub paired_devices_path: PathBuf,
}

#[derive(Debug, Default, Deserialize)]
struct LegacyAuthorizedClientsFile {
    #[serde(default)]
    clients: Vec<LegacyAuthorizedClient>,
}

#[derive(Debug, Deserialize)]
struct LegacyAuthorizedClient {
    client_id: DeviceId,
    #[serde(default)]
    client_name: String,
    #[serde(default)]
    ed25519_pubkey_hex: String,
}

#[derive(Debug, Default, Deserialize)]
struct LegacyKnownHostsFile {
    #[serde(default)]
    hosts: Vec<LegacyKnownHost>,
}

#[derive(Debug, Deserialize)]
struct LegacyEndpoint {
    ip: std::net::IpAddr,
}

#[derive(Debug, Deserialize)]
struct LegacyKnownHost {
    #[serde(default)]
    last_lan_tcp: Option<std::net::SocketAddr>,
    #[serde(default)]
    known_endpoints: Vec<LegacyEndpoint>,
    #[serde(default)]
    tailscale_ip: Option<std::net::IpAddr>,
    host_id: DeviceId,
    #[serde(default)]
    display_name: String,
    #[serde(default)]
    platform_os: String,
    #[serde(default)]
    addresses: Vec<String>,
    #[serde(default)]
    tcp_port: u16,
}

impl LegacyKnownHost {
    fn expand_endpoints(mut self) -> Self {
        let ips = self
            .last_lan_tcp
            .map(|addr| addr.ip())
            .into_iter()
            .chain(self.known_endpoints.iter().map(|ep| ep.ip))
            .chain(self.tailscale_ip);
        for ip in ips {
            let addr = ip.to_string();
            if !self.addresses.contains(&addr) {
                self.addresses.push(addr);
            }
        }
        self
    }
}

/// Load or migrate PrismLink 2.0 unified device identity (`device_identity.key`) and
/// unified trust store (`paired_devices.toml`) from a `v0.2.x` config directory.
///
/// Idempotent and non-destructive:
/// - If `device_identity.key` does not exist but `host_identity.key` does, copies the exact
///   32-byte Ed25519 seed atomically (`0600`) so the device preserves its existing `DeviceId`.
/// - Imports entries from `authorized_clients.toml` and `known_hosts.toml` (default `Ask`) into
///   `paired_devices.toml` without overwriting already-migrated v2 entries.
pub fn migrate_v02_config_dir(
    data_dir: &Path,
) -> Result<(IdentityKeypair, DeviceTrustStore, MigrationReport), PluginError> {
    let _lock = lock_store(data_dir)?;
    let device_key_path = data_dir.join("device_identity.key");
    let legacy_host_key_path = data_dir.join("host_identity.key");
    let paired_path = data_dir.join("paired_devices.toml");

    let mut report = MigrationReport {
        device_identity_path: device_key_path.clone(),
        paired_devices_path: paired_path.clone(),
        ..Default::default()
    };

    let identity = if device_key_path.exists() {
        load_identity_seed(&device_key_path)?
    } else if legacy_host_key_path.exists() {
        let kp = load_identity_seed(&legacy_host_key_path)?;
        let seed = Zeroizing::new(kp.seed_bytes());
        if atomic_create_secret_file_if_absent(&device_key_path, seed.as_slice())? {
            report.identity_migrated_from_host_key = true;
            kp
        } else {
            // Another concurrent daemon instance won the race; load the winning key.
            load_identity_seed(&device_key_path)?
        }
    } else {
        let client_key = data_dir.join("client_identity.key");
        let kp = if client_key.try_exists()? {
            load_identity_seed(&client_key)?
        } else {
            IdentityKeypair::generate()
        };
        let seed = Zeroizing::new(kp.seed_bytes());
        if atomic_create_secret_file_if_absent(&device_key_path, seed.as_slice())? {
            kp
        } else {
            load_identity_seed(&device_key_path)?
        }
    };

    if !legacy_host_key_path.try_exists()? {
        let seed = Zeroizing::new(identity.seed_bytes());
        atomic_create_secret_file_if_absent(&legacy_host_key_path, seed.as_slice())?;
    }
    let is_initial_migration = !paired_path.try_exists()?;
    let existing_raw = if !is_initial_migration {
        Some(fs::read_to_string(&paired_path)?)
    } else {
        None
    };
    let old_schema_version = existing_raw
        .as_deref()
        .and_then(|s| toml::from_str::<PairedDevicesFile>(s).ok())
        .map(|v| v.schema_version);
    let mut store = match existing_raw.as_deref() {
        Some(raw) => DeviceTrustStore::from_toml_str(raw)?,
        None => DeviceTrustStore::new(),
    };
    let now_unix = now_unix_secs();
    let mut dirty = is_initial_migration || old_schema_version.is_some_and(|v| v < 4);

    // Only import legacy v0.2 trust stores once during initial v0.2 -> 2.0 migration.
    // Prevents later HostServer `authorized_clients.toml` changes from silently upgrading
    // Per-Peer ACLs in `paired_devices.toml` on subsequent restarts.
    let legacy_auth_path = data_dir.join("authorized_clients.toml");
    if is_initial_migration
        && legacy_auth_path.exists()
        && let Ok(raw) = fs::read_to_string(&legacy_auth_path)
        && let Ok(parsed) = toml::from_str::<LegacyAuthorizedClientsFile>(&raw)
    {
        for client in parsed.clients {
            if store.get(&client.client_id).is_some() {
                continue;
            }
            let acl = PerPeerAcl::legacy();
            store.upsert(PairedDeviceRecord {
                device_id: client.client_id,
                ed25519_pubkey_hex: client.ed25519_pubkey_hex,
                display_name: if client.client_name.trim().is_empty() {
                    client.client_id.short_fingerprint()
                } else {
                    client.client_name
                },
                custom_alias: None,
                platform_os: String::new(),
                paired_at_unix: now_unix,
                last_seen_unix: 0,
                revoked: false,
                trust_source: "migrated_v02_authorized_client".into(),
                addresses: Vec::new(),
                tcp_port: 48990,
                acl,
            });
            report.imported_authorized_clients += 1;
            dirty = true;
        }
    }

    let legacy_known_path = data_dir.join("known_hosts.toml");
    if is_initial_migration
        && legacy_known_path.exists()
        && let Ok(raw) = fs::read_to_string(&legacy_known_path)
        && let Ok(parsed) = toml::from_str::<LegacyKnownHostsFile>(&raw)
    {
        for host in parsed
            .hosts
            .into_iter()
            .map(LegacyKnownHost::expand_endpoints)
        {
            if let Some(existing) = store.get_mut(&host.host_id) {
                for addr in host.addresses {
                    if !existing.addresses.contains(&addr) {
                        existing.addresses.push(addr);
                        dirty = true;
                    }
                }
                if existing.platform_os.is_empty() && !host.platform_os.is_empty() {
                    existing.platform_os = host.platform_os;
                    dirty = true;
                }
                continue;
            }
            store.upsert(PairedDeviceRecord {
                device_id: host.host_id,
                ed25519_pubkey_hex: String::new(),
                display_name: if host.display_name.trim().is_empty() {
                    host.host_id.short_fingerprint()
                } else {
                    host.display_name
                },
                custom_alias: None,
                platform_os: host.platform_os,
                paired_at_unix: now_unix,
                last_seen_unix: 0,
                revoked: false,
                trust_source: "migrated_v02_known_host".into(),
                addresses: host.addresses,
                tcp_port: if host.tcp_port == 0 {
                    48990
                } else {
                    host.tcp_port
                },
                acl: PerPeerAcl::legacy(),
            });
            report.imported_known_hosts += 1;
            dirty = true;
        }
    }

    if dirty {
        if let (Some(raw), Some(old_ver)) = (existing_raw.as_deref(), old_schema_version)
            && old_ver < 4
        {
            let backup_path = data_dir.join(format!("paired_devices.toml.v{old_ver}.bak"));
            atomic_create_secret_file_if_absent(&backup_path, raw.as_bytes())?;
        }
        store.save_to_path(&paired_path)?;
        // Verify persisted store reloads cleanly from disk.
        let _ = DeviceTrustStore::load_from_path(&paired_path)?;
    }

    Ok((identity, store, report))
}

/// Composite file metadata stamp resilient to coarse same-tick `mtime` writes and atomic renames.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileChangeStamp {
    pub modified: SystemTime,
    pub len: u64,
    #[cfg(unix)]
    pub ino: u64,
    #[cfg(unix)]
    pub ctime: i64,
    #[cfg(unix)]
    pub ctime_nsec: i64,
}

pub fn file_change_stamp(path: &Path) -> Option<FileChangeStamp> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(FileChangeStamp {
            modified,
            len: meta.len(),
            ino: meta.ino(),
            ctime: meta.ctime(),
            ctime_nsec: meta.ctime_nsec(),
        })
    }
    #[cfg(not(unix))]
    {
        Some(FileChangeStamp {
            modified,
            len: meta.len(),
        })
    }
}

/// Remove a revoked `device_id` from sibling legacy `authorized_clients.toml` (if present),
/// preserving all fields on remaining entries so `allow_auto_unlock` / `skip_approval` cannot
/// resurrect if the peer later re-pairs.
pub fn purge_legacy_authorized_client(
    dir: &Path,
    device_id: &DeviceId,
) -> Result<bool, PluginError> {
    let auth_path = dir.join("authorized_clients.toml");
    if !auth_path.try_exists()? {
        return Ok(false);
    }
    let raw = fs::read_to_string(&auth_path)?;
    let mut doc: toml::Value = toml::from_str(&raw)
        .map_err(|e| PluginError::Config(format!("invalid authorized_clients.toml: {e}")))?;
    let target = device_id.to_string();
    let removed = if let Some(clients) = doc.get_mut("clients").and_then(|v| v.as_array_mut()) {
        let before = clients.len();
        clients.retain(|entry| {
            entry
                .get("client_id")
                .and_then(|v| v.as_str())
                .is_none_or(|id| !id.eq_ignore_ascii_case(&target))
        });
        clients.len() != before
    } else {
        false
    };
    if removed {
        let serialized = toml::to_string_pretty(&doc).map_err(|e| {
            PluginError::Config(format!("failed to serialize authorized_clients.toml: {e}"))
        })?;
        atomic_write_secret_file(&auth_path, serialized.as_bytes())?;
    }
    Ok(removed)
}

/// Serialize read-modify-write operations across the native Host and the peer daemon.
pub fn lock_named_file(dir: &Path, lock_name: &str) -> Result<fs::File, PluginError> {
    fs::create_dir_all(dir)?;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join(lock_name))?;
    fs2::FileExt::lock_exclusive(&file)?;
    Ok(file)
}

pub fn lock_store(dir: &Path) -> Result<fs::File, PluginError> {
    lock_named_file(dir, ".paired_devices.lock")
}

/// Seed missing roles from one identity, never replace independent keys already pinned by peers.
pub fn ensure_identities(host_dir: &Path, client_dir: &Path) -> Result<(), PluginError> {
    let _guard = lock_store(host_dir)?;
    let paths = [
        host_dir.join("host_identity.key"),
        host_dir.join("device_identity.key"),
        client_dir.join("client_identity.key"),
    ];
    let mut source = None;
    for path in &paths {
        if path.try_exists()? {
            let key = load_identity_seed(path)?;
            source.get_or_insert(key);
        }
    }
    let seed = Zeroizing::new(
        source
            .unwrap_or_else(IdentityKeypair::generate)
            .seed_bytes(),
    );
    for path in paths {
        if !path.try_exists()? {
            atomic_create_secret_file_if_absent(&path, seed.as_slice())?;
        }
    }
    Ok(())
}

/// Upgrade desktop installations that originally stored peer and Host keys separately.
pub fn import_desktop_dir(old: &Path, host: &Path, client: &Path) -> Result<(), PluginError> {
    {
        let _guard = lock_store(host)?;
        let original = old.join("device_identity.key");
        let dest = host.join("device_identity.key");
        if old != host && original.try_exists()? && !dest.try_exists()? {
            let seed = Zeroizing::new(load_identity_seed(&original)?.seed_bytes());
            atomic_create_secret_file_if_absent(&dest, seed.as_slice())?;
        }
    }
    ensure_identities(host, client)?;
    migrate_v02_config_dir(host)?;
    let _guard = lock_store(host)?;
    let done = host.join(".desktop-import-v3");
    if done.try_exists()? {
        return Ok(());
    }
    let path = host.join("paired_devices.toml");
    let mut store = DeviceTrustStore::load_from_path(&path)?;
    if old != host {
        let previous = DeviceTrustStore::load_from_path(&old.join("paired_devices.toml"))?;
        for (id, record) in previous.devices {
            if let Some(existing) = store.get(&id) {
                if record.revoked && !existing.revoked {
                    store.revoke(&id);
                } else if existing.trust_source == "migrated_v02_known_host"
                    && !existing.revoked
                    && !record.revoked
                    && !record.ed25519_pubkey_hex.is_empty()
                    && record.trust_source != "migrated_v02_known_host"
                {
                    let mut merged = record;
                    if existing.acl.incoming_remote_control == IncomingRemotePolicy::Deny {
                        merged.acl.incoming_remote_control = IncomingRemotePolicy::Deny;
                    }
                    store.upsert(merged);
                }
            } else {
                store.upsert(record);
            }
        }
    }
    let known = client.join("known_hosts.toml");
    if client != host
        && known.try_exists()?
        && let Ok(raw) = fs::read_to_string(&known)
        && let Ok(parsed) = toml::from_str::<LegacyKnownHostsFile>(&raw)
    {
        for h in parsed
            .hosts
            .into_iter()
            .map(LegacyKnownHost::expand_endpoints)
        {
            if let Some(rec) = store.get_mut(&h.host_id) {
                if rec.addresses.is_empty() && !rec.revoked && rec.last_seen_unix == 0 {
                    rec.addresses = h.addresses;
                }
            } else {
                store.upsert(PairedDeviceRecord {
                    device_id: h.host_id,
                    display_name: h.display_name,
                    custom_alias: None,
                    platform_os: h.platform_os,
                    ed25519_pubkey_hex: String::new(),
                    addresses: h.addresses,
                    paired_at_unix: now_unix_secs(),
                    last_seen_unix: 0,
                    revoked: false,
                    tcp_port: 48990,
                    trust_source: "migrated_v02_known_host".into(),
                    acl: PerPeerAcl::legacy(),
                });
            }
        }
    }
    store.save_to_path(&path)?;
    atomic_write_secret_file(&done, b"3")
}

fn load_identity_seed(path: &Path) -> Result<IdentityKeypair, PluginError> {
    let raw = Zeroizing::new(fs::read(path)?);
    if raw.len() != 32 {
        return Err(PluginError::Config(format!(
            "corrupted identity key '{}': expected 32 bytes, got {}",
            path.display(),
            raw.len()
        )));
    }
    let mut seed = Zeroizing::new([0u8; 32]);
    seed.copy_from_slice(&raw);
    Ok(IdentityKeypair::from_seed(*seed))
}

/// Atomically create a `0600` secret file ONLY if `path` does not already exist.
/// Returns `Ok(true)` if this call created the file, or `Ok(false)` if another concurrent
/// caller created `path` first (never clobbers an existing identity key).
fn atomic_create_secret_file_if_absent(path: &Path, content: &[u8]) -> Result<bool, PluginError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let mut rand_bytes = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut rand_bytes);
    let suffix = u64::from_be_bytes(rand_bytes);
    let base_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("secret");
    let tmp_path = path.with_file_name(format!(".{base_name}.{suffix:016x}.tmp"));

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }

    let write_res: std::io::Result<()> = (|| {
        let mut file = opts.open(&tmp_path)?;
        file.write_all(content)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(PluginError::Io(e));
    }

    let link_res = fs::hard_link(&tmp_path, path);
    let _ = fs::remove_file(&tmp_path);
    match link_res {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(_) => {
            // Filesystems without hard-link support (e.g. FAT/exFAT): fall back to `create_new`.
            let mut direct_opts = OpenOptions::new();
            direct_opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                direct_opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
            }
            match direct_opts.open(path) {
                Ok(mut f) => {
                    f.write_all(content)?;
                    f.sync_all()?;
                    Ok(true)
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
                Err(e) => Err(PluginError::Io(e)),
            }
        }
    }
}

pub fn atomic_write_secret_file(path: &Path, content: &[u8]) -> Result<(), PluginError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
        }
    }
    let mut rand_bytes = [0u8; 8];
    rand::rngs::OsRng.fill_bytes(&mut rand_bytes);
    let suffix = u64::from_be_bytes(rand_bytes);
    let base_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("secret");
    let tmp_path = path.with_file_name(format!(".{base_name}.{suffix:016x}.tmp"));

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }

    let res: std::io::Result<()> = (|| {
        let mut file = opts.open(&tmp_path)?;
        file.write_all(content)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, path)?;
        Ok(())
    })();
    if let Err(e) = res {
        let _ = fs::remove_file(&tmp_path);
        return Err(PluginError::Io(e));
    }
    Ok(())
}

pub fn hex_encode_32(bytes: &[u8; 32]) -> String {
    let mut out = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn default_host_data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            return PathBuf::from(local).join("PrismLink").join("host");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("PrismLink")
                .join("host");
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("prismlink").join("host");
    }
    if let Some(home) = std::env::var_os("HOME") {
        return PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("prismlink")
            .join("host");
    }
    PathBuf::from(".prismlink-host")
}

#[cfg(test)]
mod phase5_acl_tests {
    use super::*;

    #[test]
    fn block_remote_overrides_unattended_and_all_remote_subkeys() {
        let mut acl = PerPeerAcl {
            incoming_remote_control: IncomingRemotePolicy::Unattended,
            ..PerPeerAcl::default()
        };
        acl.rules.insert("remote.input".into(), true);
        acl.rules.insert("remote.clipboard".into(), true);
        acl.rules.insert("remote.files".into(), true);
        acl.rules.insert("remote.gamepad".into(), true);
        acl.rules.insert("remote.power".into(), true);
        assert!(acl.permits("remote.input"));
        assert!(acl.permits("remote.power"));

        acl.rules.insert("block.remote".into(), true);
        for key in [
            "remote.input",
            "remote.clipboard",
            "remote.files",
            "remote.gamepad",
            "remote.power",
        ] {
            assert!(
                !acl.permits(key),
                "block.remote must deny {key} even under Unattended policy"
            );
        }
    }
}
