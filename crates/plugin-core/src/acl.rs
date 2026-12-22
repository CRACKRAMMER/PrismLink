//! Unified Ed25519 Device Trust Store (`paired_devices.toml`), Per-Peer ACL decoupling
//! pairing trust from collaboration & remote-control privileges, and automatic migration
//! from PrismLink v0.2.x (`host_identity.key`, `authorized_clients.toml`, `known_hosts.toml`).

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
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
/// - New paired peers default to P0 collaboration enabled (`telemetry`, `clipboard`,
///   `file_share`, `notifications`, `media_control`) and incoming remote control = `Ask`.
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
    #[serde(default = "default_true")]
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
}

impl Default for PerPeerAcl {
    fn default() -> Self {
        Self {
            allow_telemetry: true,
            allow_clipboard: true,
            clipboard_in_app_only: false,
            clipboard_auto_fetch_lan_mb: default_lan_auto_fetch_mb(),
            allow_file_share: true,
            allow_notifications: true,
            allow_media_control: true,
            allow_touchpad: false,
            allow_remote_fs: false,
            allow_remote_commands: false,
            incoming_remote_control: IncomingRemotePolicy::Ask,
        }
    }
}

impl PerPeerAcl {
    pub fn to_proto(&self) -> PerPeerAclProto {
        PerPeerAclProto {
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

    pub fn allows_plugin(&self, plugin_id: &str) -> bool {
        match plugin_id {
            "core.telemetry" => self.allow_telemetry,
            "core.clipboard" => self.allow_clipboard,
            "core.fileshare" => self.allow_file_share,
            "core.notification" => self.allow_notifications,
            "core.media" => self.allow_media_control,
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

#[derive(Debug, Default, Serialize, Deserialize)]
struct PairedDevicesFile {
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
    devices: BTreeMap<DeviceId, PairedDeviceRecord>,
}

impl DeviceTrustStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load_from_path(path: &Path) -> Result<Self, PluginError> {
        if !path.exists() {
            return Ok(Self::new());
        }
        let raw = fs::read_to_string(path)?;
        Self::from_toml_str(&raw)
    }

    pub fn from_toml_str(raw: &str) -> Result<Self, PluginError> {
        let parsed: PairedDevicesFile = toml::from_str(raw)
            .map_err(|e| PluginError::Config(format!("invalid paired_devices.toml: {e}")))?;
        let mut devices = BTreeMap::new();
        for rec in parsed.devices {
            devices.insert(rec.device_id, rec);
        }
        Ok(Self { devices })
    }

    pub fn to_toml_string(&self) -> Result<String, PluginError> {
        let file = PairedDevicesFile {
            schema_version: 2,
            devices: self.devices.values().cloned().collect(),
        };
        toml::to_string_pretty(&file).map_err(|e| {
            PluginError::Config(format!("failed to serialize paired_devices.toml: {e}"))
        })
    }

    pub fn save_to_path(&self, path: &Path) -> Result<(), PluginError> {
        let data = self.to_toml_string()?;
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

    pub fn update_acl(
        &mut self,
        device_id: &DeviceId,
        acl: PerPeerAcl,
    ) -> Option<PairedDeviceRecord> {
        let rec = self.devices.get_mut(device_id)?;
        rec.acl = acl;
        Some(rec.clone())
    }

    pub fn revoke(&mut self, device_id: &DeviceId) -> Option<PairedDeviceRecord> {
        let rec = self.devices.get_mut(device_id)?;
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
    #[serde(default)]
    skip_approval: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
struct LegacyKnownHostsFile {
    #[serde(default)]
    hosts: Vec<LegacyKnownHost>,
}

#[derive(Debug, Deserialize)]
struct LegacyKnownHost {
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

/// Load or migrate PrismLink 2.0 unified device identity (`device_identity.key`) and
/// unified trust store (`paired_devices.toml`) from a `v0.2.x` config directory.
///
/// Idempotent and non-destructive:
/// - If `device_identity.key` does not exist but `host_identity.key` does, copies the exact
///   32-byte Ed25519 seed atomically (`0600`) so the device preserves its existing `DeviceId`.
/// - Imports entries from `authorized_clients.toml` (mapping `skip_approval == true` to
///   `Unattended`, otherwise `Ask`) and `known_hosts.toml` (default `Ask`) into
///   `paired_devices.toml` without overwriting already-migrated v2 entries.
pub fn migrate_v02_config_dir(
    data_dir: &Path,
) -> Result<(IdentityKeypair, DeviceTrustStore, MigrationReport), PluginError> {
    fs::create_dir_all(data_dir)?;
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
        let kp = IdentityKeypair::generate();
        let seed = Zeroizing::new(kp.seed_bytes());
        if atomic_create_secret_file_if_absent(&device_key_path, seed.as_slice())? {
            kp
        } else {
            load_identity_seed(&device_key_path)?
        }
    };

    let is_initial_migration = !paired_path.exists();
    let mut store = DeviceTrustStore::load_from_path(&paired_path)?;
    let now_unix = now_unix_secs();
    let mut dirty = is_initial_migration;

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
            let acl = PerPeerAcl {
                incoming_remote_control: if client.skip_approval.unwrap_or(false) {
                    IncomingRemotePolicy::Unattended
                } else {
                    IncomingRemotePolicy::Ask
                },
                ..Default::default()
            };
            store.upsert(PairedDeviceRecord {
                device_id: client.client_id,
                ed25519_pubkey_hex: client.ed25519_pubkey_hex,
                display_name: if client.client_name.trim().is_empty() {
                    client.client_id.short_fingerprint()
                } else {
                    client.client_name
                },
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
        for host in parsed.hosts {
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
                acl: PerPeerAcl::default(),
            });
            report.imported_known_hosts += 1;
            dirty = true;
        }
    }

    if dirty {
        store.save_to_path(&paired_path)?;
    }

    Ok((identity, store, report))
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
