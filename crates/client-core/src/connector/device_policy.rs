//! Local cross-scene blocks also apply when this device is the controller.
//! Incoming remote control approval belongs to the other direction.
use super::{ClientSessionPermissions, NodeId, PathBuf};
use prismlink_plugin_core::{
    DeviceTrustStore,
    acl::{FileChangeStamp, file_change_stamp},
};

pub(super) struct ControllerPolicy {
    path: Option<PathBuf>,
    id: NodeId,
    last: Option<FileChangeStamp>,
    pub revoked: bool,
    pub can_repair: bool,
    files: bool,
    clipboard: bool,
}

impl ControllerPolicy {
    pub fn new(path: Option<PathBuf>, id: NodeId) -> Self {
        let mut this = Self {
            path,
            id,
            last: None,
            revoked: false,
            can_repair: false,
            files: true,
            clipboard: true,
        };
        this.refresh();
        this
    }

    pub fn active(&self) -> bool {
        self.path.is_some()
    }

    pub fn refresh(&mut self) -> bool {
        let Some(path) = &self.path else {
            return false;
        };
        let stamp = file_change_stamp(path);
        if stamp == self.last && (stamp.is_some() || !path.try_exists().unwrap_or(true)) {
            return false;
        }
        self.can_repair = false;
        if self.last.is_some() && stamp.is_none() {
            self.revoked = true;
            return true;
        }
        self.last = stamp;
        let Ok(store) = DeviceTrustStore::load_from_path(path) else {
            self.revoked = true;
            return true;
        };
        let record = store.get(&self.id);
        self.revoked = record.is_some_and(|r| r.revoked);
        self.can_repair = self.revoked && stamp.is_some();
        self.files = record.is_none_or(|r| r.acl.allows_outgoing_remote_files());
        self.clipboard = record.is_none_or(|r| r.acl.allows_outgoing_remote_clipboard());
        true
    }

    pub fn cap(&self, mut perms: ClientSessionPermissions) -> ClientSessionPermissions {
        perms.allow_file_transfer &= self.files && !self.revoked;
        perms.allow_clipboard &= self.clipboard && !self.revoked;
        perms
    }
}

impl ControllerPolicy {
    /// Only a successful explicit native pairing establishes collaboration trust.
    /// A password, an auto-approved login or a TLS certificate alone cannot do so.
    pub fn remember_pairing(
        &self,
        key: &[u8; 32],
        name: &str,
        address: Option<std::net::IpAddr>,
    ) -> Result<(), prismlink_plugin_core::PluginError> {
        use prismlink_plugin_core::{
            PairedDeviceRecord,
            acl::{hex_encode_32, lock_store, now_unix_secs},
        };
        let Some(path) = &self.path else {
            return Ok(());
        };
        let dir = path.parent().ok_or_else(|| {
            prismlink_plugin_core::PluginError::Config("invalid device policy path".into())
        })?;
        if !path.try_exists()? {
            prismlink_plugin_core::migrate_v02_config_dir(dir)?;
        }
        let _guard = lock_store(dir)?;
        let mut store = DeviceTrustStore::load_from_path(path)?;
        if self.can_repair
            && (!store.get(&self.id).is_some_and(|r| r.revoked)
                || file_change_stamp(path) != self.last)
        {
            return Err(prismlink_plugin_core::PluginError::Config(
                "device policy changed during re-pairing".into(),
            ));
        }
        if let Some(record) = store.get_mut(&self.id) {
            if record.revoked && self.can_repair && file_change_stamp(path) == self.last {
                record.revoked = false;
                record.acl = Default::default();
                record.paired_at_unix = now_unix_secs();
            } else if record.revoked {
                return Err(prismlink_plugin_core::PluginError::Config(
                    "device revoked during authentication".into(),
                ));
            }
            if self.can_repair || record.trust_source == "migrated_v02_known_host" {
                record.ed25519_pubkey_hex = hex_encode_32(key);
                record.trust_source = "native_pairing".into();
                record.last_seen_unix = now_unix_secs();
                if let Some(ip) = address {
                    record.merge_address(ip);
                }
                record.tcp_port = 48990;
                store.save_to_path(path)?;
            } else if let Some(ip) = address {
                let prev = record.addresses.clone();
                record.merge_address(ip);
                record.last_seen_unix = now_unix_secs();
                if record.tcp_port == 0 {
                    record.tcp_port = 48990;
                }
                if record.addresses != prev {
                    store.save_to_path(path)?;
                }
            }
            return Ok(());
        }
        let now = now_unix_secs();
        let mut rec = PairedDeviceRecord {
            device_id: self.id,
            ed25519_pubkey_hex: hex_encode_32(key),
            display_name: name.chars().take(64).collect(),
            custom_alias: None,
            platform_os: String::new(),
            paired_at_unix: now,
            last_seen_unix: now,
            revoked: false,
            trust_source: "native_pairing".into(),
            addresses: Vec::new(),
            tcp_port: 48990,
            acl: Default::default(),
        };
        if let Some(ip) = address {
            rec.merge_address(ip);
        }
        store.upsert(rec);
        store.save_to_path(path)
    }

    /// Update a trusted peer's latest reachable IP address on non-PIN reconnects so
    /// PeerDaemon stays online when DHCP or network interfaces change.
    pub fn touch_endpoint(&self, name: &str, address: Option<std::net::IpAddr>) {
        use prismlink_plugin_core::acl::{lock_store, now_unix_secs};
        let Some(path) = &self.path else { return };
        let Some(dir) = path.parent() else { return };
        if !path.try_exists().unwrap_or(false) {
            return;
        }
        let Ok(_guard) = lock_store(dir) else { return };
        let Ok(mut store) = DeviceTrustStore::load_from_path(path) else {
            return;
        };
        let Some(record) = store.get_mut(&self.id) else {
            return;
        };
        if record.revoked || record.trust_source == "migrated_v02_known_host" {
            return;
        }
        let mut changed = false;
        if let Some(ip) = address {
            let prev = record.addresses.clone();
            record.merge_address(ip);
            if record.addresses != prev {
                changed = true;
            }
        }
        if !name.trim().is_empty() && record.display_name != name {
            record.display_name = name.chars().take(64).collect();
            changed = true;
        }
        if record.tcp_port == 0 {
            record.tcp_port = 48990;
            changed = true;
        }
        let now = now_unix_secs();
        if now.saturating_sub(record.last_seen_unix) >= 60 {
            record.last_seen_unix = now;
            changed = true;
        }
        if changed {
            let _ = store.save_to_path(path);
        }
    }
}
