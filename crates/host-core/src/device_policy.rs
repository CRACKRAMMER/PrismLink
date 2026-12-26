//! Shared, local device policy for the native remote-control path. The plugin
//! daemon may run in another process. Never rely on a policy supplied by a peer.
use std::{net::IpAddr, path::Path, sync::Arc, time::Duration};

use crate::{
    HostError,
    admin_http::{HostAdminHandle, HostAdminState},
    pairing::SessionPermissions,
};
use prismlink_plugin_core::{
    DeviceTrustStore, IncomingRemotePolicy, PairedDeviceRecord, PerPeerAcl,
    acl::{FileChangeStamp, file_change_stamp, hex_encode_32, lock_store, now_unix_secs},
};
use prismlink_protocol::NodeId;

fn config(e: impl std::fmt::Display) -> HostError {
    HostError::Config(e.to_string())
}

fn load(path: &Path) -> Result<DeviceTrustStore, HostError> {
    DeviceTrustStore::from_toml_str(&std::fs::read_to_string(path)?).map_err(config)
}

pub(crate) fn limit(mut p: SessionPermissions, acl: &PerPeerAcl) -> SessionPermissions {
    if !acl.permits("remote.input") || p.view_only {
        return SessionPermissions::view_only_preset();
    }
    p.allow_gamepad &= acl.permits("remote.gamepad");
    // Host global `allow_remote_power` gates new v4 devices, while any explicit
    // historical `remote.power = false` rule from v3 continues to deny power actions.
    p.allow_remote_power &= acl.permits("remote.power");
    p.allow_clipboard &= acl.permits("remote.clipboard");
    p.allow_file_transfer &= acl.permits("remote.files");
    p
}

fn native_record(
    id: NodeId,
    key: &[u8; 32],
    name: &str,
    peer_ip: Option<IpAddr>,
) -> PairedDeviceRecord {
    let mut rec = PairedDeviceRecord {
        device_id: id,
        ed25519_pubkey_hex: hex_encode_32(key),
        display_name: name.chars().take(64).collect(),
        custom_alias: None,
        platform_os: String::new(),
        paired_at_unix: now_unix_secs(),
        last_seen_unix: now_unix_secs(),
        revoked: false,
        trust_source: "native_pairing".into(),
        addresses: Vec::new(),
        tcp_port: 48990,
        acl: PerPeerAcl::default(),
    };
    if let Some(ip) = peer_ip {
        rec.merge_address(ip);
    }
    rec
}

impl HostAdminState {
    pub(crate) fn peer_policy(&self, id: &NodeId) -> Result<Option<PerPeerAcl>, HostError> {
        let Some(path) = &self.device_policy_path else {
            return Ok(None);
        };
        let store = load(path)?;
        Ok(Some(
            store
                .get(id)
                .map(|r| {
                    let mut acl = r.acl.clone();
                    if r.revoked {
                        acl.incoming_remote_control = IncomingRemotePolicy::Deny;
                    }
                    acl
                })
                .unwrap_or_default(),
        ))
    }

    pub(crate) fn cap_permissions(&self, id: &NodeId, p: SessionPermissions) -> SessionPermissions {
        match self.peer_policy(id) {
            Ok(Some(acl)) => limit(p, &acl),
            Ok(None) => p,
            Err(_) => SessionPermissions::view_only_preset(),
        }
    }

    pub(crate) fn collaboration_trusted(
        &self,
        id: &NodeId,
        key: &[u8; 32],
    ) -> Result<bool, HostError> {
        let Some(path) = &self.device_policy_path else {
            return Ok(false);
        };
        let store = load(path)?;
        Ok(store.is_trusted(id, key)
            && store.get(id).is_some_and(|r| {
                !r.ed25519_pubkey_hex.is_empty() && r.trust_source != "migrated_v02_known_host"
            }))
    }

    pub(crate) fn restore_revoked(
        &self,
        id: NodeId,
        key: &[u8; 32],
        name: &str,
        peer_ip: Option<IpAddr>,
        stamp: FileChangeStamp,
    ) -> Result<bool, HostError> {
        let Some(path) = &self.device_policy_path else {
            return Ok(false);
        };
        let _lock = lock_store(path.parent().unwrap()).map_err(config)?;
        if file_change_stamp(path) != Some(stamp) {
            return Ok(false);
        }
        let mut store = load(path)?;
        if !store.get(&id).is_some_and(|r| r.revoked) {
            return Ok(false);
        }
        let prev_alias = store.get(&id).and_then(|r| r.custom_alias.clone());
        let mut rec = native_record(id, key, name, peer_ip);
        rec.custom_alias = prev_alias;
        store.upsert(rec);
        store.save_to_path(path).map_err(config)?;
        Ok(true)
    }

    pub(crate) fn remember_client(
        &self,
        id: NodeId,
        key: &[u8; 32],
        name: &str,
        peer_ip: Option<IpAddr>,
    ) -> Result<(), HostError> {
        let Some(path) = &self.device_policy_path else {
            return Ok(());
        };
        let _lock = lock_store(path.parent().unwrap()).map_err(config)?;
        let mut store = load(path)?;
        if let Some(existing) = store.get_mut(&id) {
            if !existing.revoked {
                let mut changed = false;
                if existing.trust_source == "migrated_v02_known_host" {
                    existing.ed25519_pubkey_hex = hex_encode_32(key);
                    existing.trust_source = "native_pairing".into();
                    existing.tcp_port = 48990;
                    changed = true;
                }
                if let Some(ip) = peer_ip {
                    let prev = existing.addresses.clone();
                    existing.merge_address(ip);
                    if existing.addresses != prev {
                        changed = true;
                    }
                }
                if !name.trim().is_empty() && existing.display_name != name {
                    existing.display_name = name.chars().take(64).collect();
                    changed = true;
                }
                if existing.tcp_port == 0 {
                    existing.tcp_port = 48990;
                    changed = true;
                }
                let now = now_unix_secs();
                if now.saturating_sub(existing.last_seen_unix) >= 60 {
                    existing.last_seen_unix = now;
                    changed = true;
                }
                if changed {
                    store.save_to_path(path).map_err(config)?;
                }
            }
        } else {
            store.upsert(native_record(id, key, name, peer_ip));
            store.save_to_path(path).map_err(config)?;
        }
        Ok(())
    }

    /// Refresh known LAN/Tailscale IP and `last_seen_unix` when an already-trusted native client
    /// reconnects so PeerDaemon can immediately dial it back without waiting for manual reconnect.
    pub(crate) fn touch_trusted_client_endpoint(
        &self,
        id: &NodeId,
        peer_ip: Option<IpAddr>,
        name: &str,
    ) {
        let Some(path) = &self.device_policy_path else {
            return;
        };
        let Some(dir) = path.parent() else { return };
        let Ok(_lock) = lock_store(dir) else { return };
        let Ok(mut store) = load(path) else { return };
        let Some(existing) = store.get_mut(id) else {
            return;
        };
        if existing.revoked || existing.trust_source == "migrated_v02_known_host" {
            return;
        }
        let mut changed = false;
        if let Some(ip) = peer_ip {
            let prev = existing.addresses.clone();
            existing.merge_address(ip);
            if existing.addresses != prev {
                changed = true;
            }
        }
        if !name.trim().is_empty() && existing.display_name != name {
            existing.display_name = name.chars().take(64).collect();
            changed = true;
        }
        if existing.tcp_port == 0 {
            existing.tcp_port = 48990;
            changed = true;
        }
        let now = now_unix_secs();
        if now.saturating_sub(existing.last_seen_unix) >= 60 {
            existing.last_seen_unix = now;
            changed = true;
        }
        if changed {
            let _ = store.save_to_path(path);
        }
    }

    pub(crate) fn forget_peer(&self, id: &NodeId) -> Result<bool, HostError> {
        let Some(path) = &self.device_policy_path else {
            return Ok(false);
        };
        let _lock = lock_store(path.parent().unwrap()).map_err(config)?;
        let mut store = load(path)?;
        if store.revoke(id).is_none() {
            return Ok(false);
        }
        store.save_to_path(path).map_err(config)?;
        Ok(true)
    }
}

// Changes come via atomic rename, including those made while the Host is running
// independently of the launcher. No polling of disk while the host is idle.
pub(crate) fn watch(state: &Arc<HostAdminState>) {
    let Some(path) = state.device_policy_path.clone() else {
        return;
    };
    let weak = Arc::downgrade(state);
    tokio::spawn(async move {
        let mut last: Option<FileChangeStamp> = None;
        let mut cached = None;
        loop {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let Some(s) = weak.upgrade() else { break };
            if *s.shutdown_tx.borrow() {
                break;
            }
            if s.active_sessions.read().unwrap().is_empty()
                && s.pending_approvals.lock().unwrap().is_empty()
                && s.resumable_sessions.lock().unwrap().is_empty()
            {
                last = None;
                continue;
            }
            let stamp = file_change_stamp(&path);
            if stamp.is_none() || stamp != last || cached.is_none() {
                cached = load(&path).ok();
                last = stamp;
            }
            // Re-check even on cache hits. A session can be admitted concurrently
            // with a policy change between the approval and registration steps.
            let result = cached.as_ref();
            let denied = |id: &NodeId| match result {
                Some(store) => store.get(id).is_some_and(|r| {
                    r.revoked
                        || r.acl.effective_incoming_remote_policy() == IncomingRemotePolicy::Deny
                }),
                None => true,
            };
            s.pending_approvals.lock().unwrap().retain(|_, v| {
                if let Some(expected) = v.repair_stamp {
                    return stamp == Some(expected) && result.is_some();
                }
                v.info
                    .client_id
                    .parse::<NodeId>()
                    .is_ok_and(|id| !denied(&id))
            });
            s.resumable_sessions
                .lock()
                .unwrap()
                .retain(|_, e| !denied(&e.client_node_id));
            let sessions: Vec<_> = s
                .active_sessions
                .read()
                .unwrap()
                .iter()
                .filter(|(_, e)| e.info.transport == "native-udp")
                .map(|(sid, e)| (*sid, e.client_node_id, e.kick_tx.clone()))
                .collect();
            for (sid, id, kick) in sessions {
                if denied(&id) {
                    let _ = kick.send(true);
                } else if let Some(store) = result
                    && let Some(base) = s.control_arbiter.base_permissions_of(sid)
                {
                    let reduced = limit(
                        base,
                        store
                            .get(&id)
                            .map(|r| &r.acl)
                            .unwrap_or(&PerPeerAcl::default()),
                    );
                    if reduced != base {
                        HostAdminHandle::new(s.clone())
                            .update_session_permissions(&sid.to_string(), reduced);
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_blocks_override_remote_grants_and_view_only_cannot_gain_input() {
        let mut a = PerPeerAcl::default();
        let p = SessionPermissions::default();
        // Converged policy: keyboard/mouse, gamepad, clipboard, and files are enabled by default.
        assert!(limit(p, &a).can_clipboard());
        assert!(limit(p, &a).can_file_transfer());
        assert!(limit(p, &a).can_gamepad());
        a.allow_clipboard = false;
        assert!(!limit(p, &a).can_clipboard());
        a.allow_clipboard = true;
        a.rules.insert("block.files".into(), true);
        assert!(!limit(p, &a).can_file_transfer());
        assert!(limit(p, &a).can_clipboard());
        a.rules.insert("remote.input".into(), false);
        assert_eq!(limit(p, &a), SessionPermissions::view_only_preset());
    }
}
