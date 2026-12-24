//! Shared, local device policy for the native remote-control path. The plugin
//! daemon may run in another process. Never rely on a policy supplied by a peer.
use std::{path::Path, sync::Arc, time::Duration};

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
    p.allow_remote_power &= acl.permits("remote.power");
    p.allow_clipboard &= acl.permits("remote.clipboard");
    p.allow_file_transfer &= acl.permits("remote.files");
    p
}

fn native_record(id: NodeId, key: &[u8; 32], name: &str) -> PairedDeviceRecord {
    PairedDeviceRecord {
        device_id: id,
        ed25519_pubkey_hex: hex_encode_32(key),
        display_name: name.chars().take(64).collect(),
        platform_os: String::new(),
        paired_at_unix: now_unix_secs(),
        last_seen_unix: now_unix_secs(),
        revoked: false,
        trust_source: "native_pairing".into(),
        addresses: Vec::new(),
        tcp_port: 48990,
        acl: PerPeerAcl::default(),
    }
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
        store.upsert(native_record(id, key, name));
        store.save_to_path(path).map_err(config)?;
        Ok(true)
    }

    pub(crate) fn remember_client(
        &self,
        id: NodeId,
        key: &[u8; 32],
        name: &str,
    ) -> Result<(), HostError> {
        let Some(path) = &self.device_policy_path else {
            return Ok(());
        };
        let _lock = lock_store(path.parent().unwrap()).map_err(config)?;
        let mut store = load(path)?;
        if let Some(existing) = store.get_mut(&id) {
            if !existing.revoked && existing.trust_source == "migrated_v02_known_host" {
                existing.ed25519_pubkey_hex = hex_encode_32(key);
                existing.trust_source = "native_pairing".into();
                existing.last_seen_unix = now_unix_secs();
                existing.tcp_port = 48990;
                store.save_to_path(path).map_err(config)?;
            }
        } else {
            store.upsert(native_record(id, key, name));
            store.save_to_path(path).map_err(config)?;
        }
        Ok(())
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
                    r.revoked || r.acl.incoming_remote_control == IncomingRemotePolicy::Deny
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
        assert!(!limit(p, &a).can_clipboard());
        for key in ["remote.clipboard", "remote.files"] {
            a.rules.insert(key.into(), true);
        }
        assert!(limit(p, &a).can_file_transfer());
        assert!(limit(p, &a).can_clipboard());
        a.rules.insert("block.files".into(), true);
        assert!(!limit(p, &a).can_file_transfer());
        assert!(limit(p, &a).can_clipboard());
        a.rules.insert("remote.input".into(), false);
        assert_eq!(limit(p, &a), SessionPermissions::view_only_preset());
    }
}
