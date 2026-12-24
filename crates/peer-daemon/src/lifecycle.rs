//! User-session collaboration is independent of the native screen capture service.
use super::*;
use prismlink_plugin_core::{
    IncomingRemotePolicy,
    acl::{FileChangeStamp, file_change_stamp, lock_store},
    atomic_write_secret_file,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    path::{Component, Path},
    sync::atomic::Ordering,
    time::Instant,
};

fn is_sensitive_send_path(canon_path: &Path) -> bool {
    let comps: Vec<String> = canon_path
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str().map(|v| v.to_ascii_lowercase()),
            _ => None,
        })
        .collect();
    if comps.is_empty() {
        return false;
    }
    if let Some(last) = comps.last()
        && matches!(
            last.as_str(),
            "host_identity.key"
                | "device_identity.key"
                | "client_identity.key"
                | "paired_devices.toml"
                | "adb_identity_rsa.pem"
                | "commands.toml"
                | "admin_session.json"
                | "host.toml"
                | "authorized_clients.toml"
                | "audit_log.jsonl"
                | "web_tls_cert.pem"
                | "web_tls_key.pem"
                | ".prismlink-host"
        )
    {
        return true;
    }
    if comps
        .iter()
        .any(|c| matches!(c.as_str(), ".ssh" | ".gnupg" | ".aws" | ".kube" | ".docker"))
    {
        return true;
    }
    comps.windows(2).any(|w| {
        matches!(
            (w[0].as_str(), w[1].as_str()),
            (".config", "prismlink")
                | (".prismlink-host", _)
                | ("roaming", "prismlink")
                | ("local", "prismlink")
        )
    }) || comps.windows(3).any(|w| {
        matches!(
            (w[0].as_str(), w[1].as_str(), w[2].as_str()),
            (".local", "share", "prismlink")
                | (".local", "state", "prismlink")
                | ("application support", "prismlink", _)
        )
    })
}

impl PeerDaemon {
    pub fn set_collaboration_enabled(&self, enabled: bool) -> Result<(), DaemonError> {
        let marker = self
            .core
            .config
            .paired_devices_path
            .with_file_name("collaboration.paused");
        if enabled {
            match std::fs::remove_file(marker) {
                Ok(()) => (),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                Err(e) => return Err(e.into()),
            }
            self.core.enabled.store(true, Ordering::Release);
        } else {
            let result = atomic_write_secret_file(&marker, b"paused");
            let mut affected: HashSet<DeviceId> = self.core.pause().into_iter().collect();
            for p in self.plugin_bus().context().list_connected_peers() {
                affected.insert(p.device_id);
            }
            for id in affected {
                self.cancel_access(id);
            }
            result?;
        }
        Ok(())
    }

    /// Non-persistent runtime shutdown helper for FFI/service teardown: disconnects all peers
    /// and cancels active transfers without writing `collaboration.paused` to disk.
    pub fn shutdown_connections(&self) {
        let mut affected: HashSet<DeviceId> = self.core.pause().into_iter().collect();
        for p in self.plugin_bus().context().list_connected_peers() {
            affected.insert(p.device_id);
        }
        for id in affected {
            self.cancel_access(id);
        }
    }

    pub(super) fn cancel_access(&self, id: DeviceId) {
        self.fileshare.cancel_peer(id);
        self.clipboard.enforce_policy(id, &PerPeerAcl::default());
        self.notification.clear_peer(id);
        self.core.media_broker.close_sessions_for_peer(id);
        self.core.bulk_tokens.revoke_peer_tokens(id);
        self.core.connections.disconnect_peer(&id);
    }

    pub(super) fn enforce_peer_policy(&self, id: DeviceId, acl: &PerPeerAcl) {
        if acl.incoming_remote_control == IncomingRemotePolicy::Deny {
            self.core.media_broker.close_sessions_for_peer(id);
        }
        self.media.enforce_policy(id, acl);
        self.fileshare.enforce_policy(id, acl);
        if self.plugin_bus().context().clipboard_link_allowed(id, acl) {
            self.clipboard.enforce_policy(id, acl);
        } else {
            self.clipboard.enforce_policy(id, &PerPeerAcl::default());
            self.core
                .bulk_tokens
                .revoke_plugin_tokens(id, PLUGIN_ID_CLIPBOARD, |_, _| true);
        }
        self.notification.enforce_policy(id, acl);
        let cap = prismlink_plugin_core::fileshare::receive_cap(acl);
        self.core
            .bulk_tokens
            .revoke_plugin_tokens(id, PLUGIN_ID_FILESHARE, |_, bytes| {
                !acl.permits("files.receive.file") || bytes > cap
            });
        if !acl.permits("clipboard.send.image") || !acl.permits("clipboard.send.text") {
            self.core
                .bulk_tokens
                .revoke_plugin_tokens(id, PLUGIN_ID_CLIPBOARD, |item, _| {
                    !acl.permits(if item.starts_with("txt-") {
                        "clipboard.send.text"
                    } else {
                        "clipboard.send.image"
                    })
                });
        }
    }

    fn refresh_external_changes(&self) -> Result<(), DaemonError> {
        let path = &self.core.config.paired_devices_path;
        // Same order as lock_policy in pairing and revocation. Taking the file
        // lock first here deadlocks when a PIN arrives during a disk refresh.
        let mut store = self.core.trust_store.write().unwrap();
        let file_lock = path.parent().map(lock_store).transpose()?;
        let mut raw = None;
        let mut last_err = None;
        for attempt in 0..3 {
            match std::fs::read_to_string(path) {
                Ok(s) => {
                    raw = Some(s);
                    break;
                }
                Err(e) => {
                    last_err = Some(e);
                    if attempt < 2 {
                        std::thread::sleep(Duration::from_millis(25));
                    }
                }
            }
        }
        let raw = raw.ok_or_else(|| DaemonError::Io(last_err.unwrap()))?;
        let current = DeviceTrustStore::from_toml_str(&raw)?;
        let live = self.plugin_bus().context().list_connected_peers();
        let affected: Vec<_> = live
            .iter()
            .filter_map(|p| current.get(&p.device_id))
            .filter(|r| !r.revoked)
            .cloned()
            .collect();
        let removed: Vec<_> = store
            .list_active()
            .iter()
            .map(|r| r.device_id)
            .chain(live.iter().map(|p| p.device_id))
            .filter(|id| current.get(id).is_none_or(|r| r.revoked))
            .collect();
        *store = current;
        drop(file_lock);
        drop(store);
        for id in removed {
            self.cancel_access(id);
        }
        for r in affected {
            self.enforce_peer_policy(r.device_id, &r.acl);
        }
        Ok(())
    }

    pub(super) fn start_maintenance(daemon: &Arc<Self>) {
        let weak = Arc::downgrade(daemon);
        tokio::spawn(async move {
            let mut last: Option<FileChangeStamp> = None;
            let mut retry = HashMap::<DeviceId, (Instant, u64)>::new();
            loop {
                tokio::time::sleep(Duration::from_millis(500)).await;
                let Some(d) = weak.upgrade() else { break };
                let stamp = file_change_stamp(&d.core.config.paired_devices_path);
                if last != stamp || last.is_none() {
                    let d_refresh = Arc::clone(&d);
                    let refresh_res =
                        tokio::task::spawn_blocking(move || d_refresh.refresh_external_changes())
                            .await
                            .unwrap_or_else(|e| {
                                Err(DaemonError::Io(std::io::Error::other(e.to_string())))
                            });
                    if let Err(e) = refresh_res {
                        tracing::warn!(%e, "cannot read current peer permissions, pausing collaboration");
                        let mut affected: HashSet<DeviceId> = d.core.pause().into_iter().collect();
                        for p in d.plugin_bus().context().list_connected_peers() {
                            affected.insert(p.device_id);
                        }
                        for id in affected {
                            d.cancel_access(id);
                        }
                        last = None;
                        retry.clear();
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        continue;
                    }
                    last = stamp;
                }
                if !d.core.enabled() {
                    retry.clear();
                    continue;
                }
                let now = Instant::now();
                let store = d.core.trust_store.read().unwrap();
                retry.retain(|id, _| store.get(id).is_some_and(|r| !r.revoked));
                for record in store.list_active() {
                    let id = record.device_id;
                    if d.core.connections.is_connected(&id) {
                        retry.remove(&id);
                        continue;
                    }
                    // Only redial previously authenticated collaboration endpoints; never
                    // dial an address copied from a remote desktop directory as a peer.
                    if record.ed25519_pubkey_hex.is_empty()
                        || record.last_seen_unix == 0
                        || record.tcp_port == 0
                    {
                        continue;
                    }
                    let Some(ip) = record
                        .addresses
                        .first()
                        .and_then(|ip| ip.parse::<IpAddr>().ok())
                    else {
                        continue;
                    };
                    let entry = retry.entry(id).or_insert((now + Duration::from_secs(2), 4));
                    if now < entry.0 {
                        continue;
                    }
                    let addr = SocketAddr::new(ip, record.tcp_port);
                    entry.0 = now + Duration::from_secs(entry.1);
                    entry.1 = (entry.1 * 2).min(60);
                    let core = d.core.clone();
                    tokio::spawn(async move {
                        if core.enabled() && !core.connections.is_connected(&id) {
                            let _ = tokio::time::timeout(
                                Duration::from_secs(3),
                                core.connect_to_peer(addr, Some(id), None, false),
                            )
                            .await;
                        }
                    });
                }
            }
        });
        let weak = Arc::downgrade(daemon);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(2)).await;
                let Some(d) = weak.upgrade() else { break };
                if d.core.enabled() && d.core.connections.connected_count() > 0 {
                    let media = d.media.clone();
                    let context = d.plugin_bus().context().clone();
                    drop(d);
                    media.refresh_local_states(&context).await;
                }
            }
        });
    }

    pub fn pending_files(&self) -> Vec<PendingFile> {
        self.fileshare.pending_files()
    }
    pub fn resolve_file(
        &self,
        device_id: DeviceId,
        transfer_id: u64,
        accepted: bool,
    ) -> Result<(), DaemonError> {
        Ok(self
            .fileshare
            .resolve_file(device_id, transfer_id, accepted)?)
    }

    pub(super) async fn handle_file(
        &self,
        action: &str,
        params: &Value,
    ) -> Result<Value, DaemonError> {
        let id = ipc::parse_device_id(params["device_id"].as_str().unwrap_or_default())?;
        if action == "resolve" {
            let token = params["transfer_id"]
                .as_str()
                .and_then(|s| s.parse().ok())
                .ok_or_else(|| DaemonError::Ipc("invalid transfer id".into()))?;
            self.resolve_file(id, token, params["accepted"].as_bool().unwrap_or(false))?;
            Ok(json!({"resolved":true}))
        } else {
            let path = std::path::Path::new(params["path"].as_str().unwrap_or_default());
            if !path.is_absolute() || !path.symlink_metadata()?.is_file() {
                return Err(DaemonError::Ipc("choose a local regular file".into()));
            }
            let canon = std::fs::canonicalize(path)?;
            if is_sensitive_send_path(&canon) {
                return Err(DaemonError::Ipc(
                    "refused to share protected credential or config file".into(),
                ));
            }
            let transfer_id = self
                .fileshare
                .send_file_to_peer(self.plugin_bus().context(), id, &canon, None, 0, 1)
                .await?;
            Ok(json!({"transfer_id":transfer_id.to_string()}))
        }
    }

    pub(super) async fn connect_ipc(
        &self,
        tcp_addr: String,
        pin: Option<String>,
        expected: Option<String>,
    ) -> Result<Value, DaemonError> {
        let address = tcp_addr
            .trim()
            .parse()
            .map_err(|_| DaemonError::Ipc("invalid peer address".into()))?;
        let id = expected
            .as_deref()
            .filter(|x| !x.is_empty())
            .map(ipc::parse_device_id)
            .transpose()?;
        let (peer, _) = self.connect_to_peer(address, id, pin, false).await?;
        Ok(json!({"device_id":peer.to_string()}))
    }
}
