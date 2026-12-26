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
                | "daemon-ipc.json"
                | "daemon.toml"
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
            self.core.trigger_reconnect_all();
            self.core.media_sync_notify.notify_one();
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
        self.clipboard.enforce_policy(id, &PerPeerAcl::deny_all());
        self.notification.clear_peer(id);
        self.core.media_broker.close_sessions_for_peer(id);
        self.core.bulk_tokens.revoke_peer_tokens(id);
        self.core.connections.disconnect_peer(&id);
    }

    pub(super) fn enforce_peer_policy(&self, id: DeviceId, acl: &PerPeerAcl) {
        if acl.effective_incoming_remote_policy() == IncomingRemotePolicy::Deny {
            self.core.media_broker.close_sessions_for_peer(id);
        }
        self.media.enforce_policy(id, acl);
        self.fileshare.enforce_policy(id, acl);
        if self.plugin_bus().context().clipboard_link_allowed(id, acl) {
            self.clipboard.enforce_policy(id, acl);
        } else {
            self.clipboard.enforce_policy(id, &PerPeerAcl::deny_all());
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
            let in_flight: Arc<std::sync::Mutex<std::collections::HashSet<DeviceId>>> =
                Arc::new(std::sync::Mutex::new(std::collections::HashSet::new()));
            let mut consecutive_refresh_errors: u32 = 0;
            let mut paused_by_io_error = false;
            loop {
                let Some(d) = weak.upgrade() else { break };
                let reconnect_notify = Arc::clone(&d.core.reconnect_notify);
                drop(d);
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(3)) => {}
                    _ = reconnect_notify.notified() => {
                        retry.clear();
                    }
                }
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
                        consecutive_refresh_errors = consecutive_refresh_errors.saturating_add(1);
                        tracing::warn!(
                            %e,
                            attempts = consecutive_refresh_errors,
                            "transient error reading peer permissions; retrying"
                        );
                        if consecutive_refresh_errors >= 5 && d.core.enabled() {
                            tracing::error!(
                                %e,
                                "peer permissions unreadable after 5 consecutive attempts, temporarily pausing collaboration until readable"
                            );
                            let mut affected: HashSet<DeviceId> =
                                d.core.pause().into_iter().collect();
                            for p in d.plugin_bus().context().list_connected_peers() {
                                affected.insert(p.device_id);
                            }
                            for id in affected {
                                d.cancel_access(id);
                            }
                            paused_by_io_error = true;
                        }
                        last = None;
                        retry.clear();
                        tokio::time::sleep(Duration::from_secs(2)).await;
                        continue;
                    }
                    consecutive_refresh_errors = 0;
                    if paused_by_io_error {
                        let paused_marker = d
                            .core
                            .config
                            .paired_devices_path
                            .with_file_name("collaboration.paused");
                        if !paused_marker.exists() {
                            tracing::info!(
                                "peer permissions file recovered; automatically resuming collaboration"
                            );
                            d.core.enabled.store(true, Ordering::Release);
                            retry.clear();
                        }
                        paused_by_io_error = false;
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
                let local_is_loopback = d.listen_addr.ip().is_loopback();
                for record in store.list_active() {
                    let id = record.device_id;
                    if d.core.connections.is_connected(&id) {
                        retry.remove(&id);
                        d.core.set_dial_error(id, None);
                        continue;
                    }
                    // Never auto-dial legacy known_hosts lacking verified Ed25519 keys.
                    if record.ed25519_pubkey_hex.is_empty()
                        || record.trust_source == "migrated_v02_known_host"
                    {
                        continue;
                    }
                    let default_port = if record.tcp_port == 0 {
                        DEFAULT_PEER_TCP_PORT
                    } else {
                        record.tcp_port
                    };
                    let mut candidate_ips: Vec<(IpAddr, u16)> = Vec::new();
                    if let Some((disc_port, disc_ips)) = d.core.discovered_peer_addrs(&id) {
                        let p = if disc_port == 0 {
                            default_port
                        } else {
                            disc_port
                        };
                        for ip in disc_ips {
                            candidate_ips.push((ip, p));
                        }
                    }
                    for raw in &record.addresses {
                        if let Ok(ip) = raw.parse::<IpAddr>() {
                            if ip.is_loopback() && !local_is_loopback {
                                continue;
                            }
                            if !candidate_ips.iter().any(|(existing, _)| *existing == ip) {
                                candidate_ips.push((ip, default_port));
                            }
                        }
                    }
                    if candidate_ips.is_empty() {
                        continue;
                    }
                    candidate_ips.sort_by_key(|(ip, _)| prismlink_net::mdns_ip_sort_key(*ip));
                    candidate_ips.truncate(4);

                    let entry = retry.entry(id).or_insert((now, 4));
                    if now < entry.0 {
                        continue;
                    }
                    // A13: At most one concurrent auto-redial attempt per peer so slow/unreachable
                    // candidate scans never overlap or overwrite fresh connected state.
                    if !in_flight.lock().unwrap().insert(id) {
                        continue;
                    }
                    let addrs: Vec<SocketAddr> = candidate_ips
                        .into_iter()
                        .map(|(ip, port)| SocketAddr::new(ip, port))
                        .collect();
                    entry.0 = now + Duration::from_secs(entry.1);
                    entry.1 = (entry.1 * 2).min(60);
                    let core = d.core.clone();
                    let in_flight_ref = Arc::clone(&in_flight);
                    tokio::spawn(async move {
                        struct InFlightGuard(
                            Arc<std::sync::Mutex<std::collections::HashSet<DeviceId>>>,
                            DeviceId,
                        );
                        impl Drop for InFlightGuard {
                            fn drop(&mut self) {
                                self.0.lock().unwrap().remove(&self.1);
                            }
                        }
                        let _guard = InFlightGuard(in_flight_ref, id);
                        let mut last_err: Option<String> = None;
                        for addr in addrs {
                            if !core.enabled() || core.connections.is_connected(&id) {
                                return;
                            }
                            match tokio::time::timeout(
                                Duration::from_secs(8),
                                core.connect_to_peer(addr, Some(id), None, false),
                            )
                            .await
                            {
                                Ok(Ok(_)) => {
                                    core.set_dial_error(id, None);
                                    return;
                                }
                                Ok(Err(err)) => {
                                    tracing::debug!(%id, %addr, %err, "peer auto-redial attempt failed");
                                    last_err = Some(format!("{addr}: {err}"));
                                }
                                Err(_) => {
                                    tracing::debug!(%id, %addr, "peer auto-redial timed out (8s)");
                                    last_err = Some(format!("{addr}: connection timed out"));
                                }
                            }
                        }
                        if !core.connections.is_connected(&id)
                            && let Some(err) = last_err
                        {
                            core.set_dial_error(id, Some(err));
                        }
                    });
                }
            }
        });

        if !daemon.listen_addr.ip().is_loopback() {
            let weak_adv = Arc::downgrade(daemon);
            tokio::spawn(async move {
                let mut guard: Option<prismlink_net::MdnsAdvertisementGuard> = None;
                let mut advertised_name = String::new();
                loop {
                    let Some(d) = weak_adv.upgrade() else { break };
                    let enabled = d.core.enabled() && d.discovery_mdns_enabled();
                    let cur_name = d.core.device_name();
                    let device_id = d.device_id();
                    let port = d.listen_addr.port();
                    let os = match d.core.config.platform {
                        PlatformOs::Linux => "linux",
                        PlatformOs::Windows => "windows",
                        PlatformOs::Macos => "macos",
                        PlatformOs::Android => "android",
                        PlatformOs::Web => "web",
                        PlatformOs::Unspecified => "unknown",
                    };
                    if enabled && (guard.is_none() || advertised_name != cur_name) {
                        drop(guard.take());
                        let name_clone = cur_name.clone();
                        let res = tokio::task::spawn_blocking(move || {
                            prismlink_net::MdnsDiscoveryProvider::advertise_peer(
                                device_id,
                                &name_clone,
                                os,
                                port,
                            )
                        })
                        .await;
                        match res {
                            Ok(Ok(g)) => {
                                advertised_name = cur_name;
                                guard = Some(g);
                            }
                            Ok(Err(err)) => {
                                tracing::debug!(%err, "peer mDNS advertisement failed");
                            }
                            Err(_) => {}
                        }
                    } else if !enabled && guard.is_some() {
                        drop(guard.take());
                        advertised_name.clear();
                    }
                    let notify = Arc::clone(&d.core.name_change_notify);
                    drop(d);
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(15)) => {}
                        _ = notify.notified() => {}
                    }
                }
            });

            let weak_disc = Arc::downgrade(daemon);
            tokio::spawn(async move {
                let mut seen_discovered = HashMap::<DeviceId, Vec<IpAddr>>::new();
                let mut first_cycle = true;
                loop {
                    if !first_cycle {
                        let Some(d) = weak_disc.upgrade() else { break };
                        let notify = Arc::clone(&d.core.reconnect_notify);
                        drop(d);
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(10)) => {}
                            _ = notify.notified() => {}
                        }
                    }
                    first_cycle = false;
                    let Some(d) = weak_disc.upgrade() else { break };
                    let use_mdns = d.discovery_mdns_enabled();
                    let use_tailscale = d.discovery_tailscale_enabled();
                    if !d.core.enabled() || (!use_mdns && !use_tailscale) {
                        continue;
                    }
                    // Skip background mDNS/Tailscale discovery when there are zero offline paired
                    // peers waiting to reconnect (eliminates idle network/subprocess wakeups).
                    let has_offline_paired_peers = {
                        let store = d.core.trust_store.read().unwrap();
                        store.list_active().into_iter().any(|r| {
                            !r.ed25519_pubkey_hex.is_empty()
                                && r.trust_source != "migrated_v02_known_host"
                                && !d.core.connections.is_connected(&r.device_id)
                        })
                    };
                    if !has_offline_paired_peers {
                        continue;
                    }
                    let local_id = d.device_id();
                    let mut updates: HashMap<DeviceId, (u16, Vec<IpAddr>)> = HashMap::new();

                    if use_mdns
                        && let Ok(found) = prismlink_net::MdnsDiscoveryProvider::discover_peers(
                            Duration::from_millis(1200),
                        )
                        .await
                    {
                        for rec in found {
                            if rec.device_id == local_id || rec.addresses.is_empty() {
                                continue;
                            }
                            updates.insert(rec.device_id, (rec.peer_port, rec.addresses));
                        }
                    }

                    if use_tailscale
                        && let Ok(ts) = prismlink_net::TailscaleLocalApi::default().status().await
                        && ts.backend_state.eq_ignore_ascii_case("Running")
                    {
                        struct ActivePeerSummary {
                            device_id: DeviceId,
                            display_name: String,
                            custom_alias: Option<String>,
                            addresses: Vec<String>,
                            tcp_port: u16,
                        }
                        let active_peers: Vec<ActivePeerSummary> = {
                            let store = d.core.trust_store.read().unwrap();
                            store
                                .list_active()
                                .into_iter()
                                .filter(|r| {
                                    !r.ed25519_pubkey_hex.is_empty()
                                        && r.trust_source != "migrated_v02_known_host"
                                })
                                .map(|r| ActivePeerSummary {
                                    device_id: r.device_id,
                                    display_name: r.display_name.clone(),
                                    custom_alias: r.custom_alias.clone(),
                                    addresses: r.addresses.clone(),
                                    tcp_port: r.tcp_port,
                                })
                                .collect()
                        };
                        for ts_peer in ts.peers.into_iter().filter(|p| p.online) {
                            let ts_short = ts_peer
                                .dns_name
                                .split('.')
                                .next()
                                .unwrap_or("")
                                .to_ascii_lowercase();
                            let ts_host = ts_peer.host_name.to_ascii_lowercase();
                            for peer in &active_peers {
                                let ip_match = ts_peer
                                    .tailscale_ips
                                    .iter()
                                    .any(|ip| peer.addresses.iter().any(|s| s == &ip.to_string()));
                                let name_match = (!ts_host.is_empty()
                                    && (peer.display_name.eq_ignore_ascii_case(&ts_host)
                                        || peer
                                            .custom_alias
                                            .as_deref()
                                            .is_some_and(|a| a.eq_ignore_ascii_case(&ts_host))))
                                    || (!ts_short.is_empty()
                                        && peer.display_name.eq_ignore_ascii_case(&ts_short));
                                if ip_match || name_match {
                                    let entry =
                                        updates.entry(peer.device_id).or_insert_with(|| {
                                            (
                                                if peer.tcp_port == 0 {
                                                    DEFAULT_PEER_TCP_PORT
                                                } else {
                                                    peer.tcp_port
                                                },
                                                Vec::new(),
                                            )
                                        });
                                    for ip in &ts_peer.tailscale_ips {
                                        if !entry.1.contains(ip) {
                                            entry.1.push(*ip);
                                        }
                                    }
                                }
                            }
                        }
                    }

                    let mut should_wake_dialer = false;
                    for (pid, (port, mut ips)) in updates {
                        ips.sort_by_key(|&ip| prismlink_net::mdns_ip_sort_key(ip));
                        ips.dedup();
                        let is_trusted_offline = {
                            let store = d.core.trust_store.read().unwrap();
                            store.get(&pid).is_some_and(|r| {
                                !r.revoked
                                    && !r.ed25519_pubkey_hex.is_empty()
                                    && r.trust_source != "migrated_v02_known_host"
                            })
                        } && !d.core.connections.is_connected(&pid);

                        d.core.set_discovered_peer_addrs(pid, port, ips.clone());
                        let changed = seen_discovered.get(&pid) != Some(&ips);
                        if changed {
                            seen_discovered.insert(pid, ips.clone());
                            if is_trusted_offline {
                                should_wake_dialer = true;
                            }
                        }
                    }
                    if should_wake_dialer {
                        d.core.reconnect_notify.notify_one();
                    }
                }
            });
        }

        platform_adapters::start_media_event_watcher();
        let weak = Arc::downgrade(daemon);
        let core_media_notify = Arc::clone(&daemon.core.media_sync_notify);
        tokio::spawn(async move {
            let media_notify = platform_adapters::media_change_notify();
            let mut first = true;
            loop {
                if !first {
                    let fallback = if platform_adapters::is_local_media_playing() {
                        Duration::from_secs(10)
                    } else {
                        Duration::from_secs(30)
                    };
                    tokio::select! {
                        _ = media_notify.notified() => {
                            // Briefly coalesce bursts of MPRIS/SMTC/CoreFoundation property signals.
                            tokio::time::sleep(Duration::from_millis(60)).await;
                        }
                        _ = core_media_notify.notified() => {}
                        _ = tokio::time::sleep(fallback) => {}
                    }
                }
                first = false;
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
