pub mod config;
pub mod control_plane;
pub mod error;
pub mod ipc;
mod lifecycle;
pub mod media_broker;
pub use config::{
    DaemonConfig, default_clipboard_hotkey, default_config_dir, default_daemon_config_path,
};
pub use prismlink_plugin_core::fileshare::PendingFile;
pub mod platform_adapters;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use prismlink_media_common::{CLIPBOARD_DEFAULT_LRU_MAX_BYTES, ClipboardOsMetadata};
use prismlink_net::{BulkTokenRegistry, TlsBulkStreamTransport};
use prismlink_plugin_core::{
    AndroidHostTier, ClipboardPlugin, CommandWhitelist, DeviceTelemetrySnapshot, DeviceTrustStore,
    FileSharePlugin, MediaControlAction, MediaControlPlugin, MediaPlatformBridge, MigrationReport,
    NoopClipboardApplier, NoopMediaBridge, NoopNotificationBridge, NoopRingHandler,
    NoopTouchpadBridge, NoopUrlShareHandler, NotificationPlatformBridge, NotificationPlugin,
    OsClipboardApplier, PLUGIN_ID_CLIPBOARD, PLUGIN_ID_FILESHARE, PLUGIN_ID_MEDIA,
    PLUGIN_ID_NOTIFICATION, PairedDeviceRecord, PeerPlugin, PerPeerAcl, PluginBus, PluginContext,
    RemoteCommandsPlugin, RemoteFsPlugin, RingDeviceHandler, TelemetryPlugin,
    TouchpadPlatformBridge, TouchpadPlugin, UrlShareHandler, migrate_v02_config_dir,
};
use prismlink_protocol::DeviceId;
use prismlink_protocol::proto::{OpenMediaSessionRequest, OpenMediaSessionResponse, PlatformOs};

pub use control_plane::{
    ConnectPeerOutcome, ControlPlaneConfig, ControlPlaneCore, DEFAULT_PEER_TCP_PORT,
    PeerConnectionTable,
};
pub use error::DaemonError;
pub use ipc::{
    DaemonEventStream, DaemonIpcClient, DaemonIpcEvent, DaemonIpcHandler, DaemonIpcRequest,
    DaemonIpcResponse, DaemonStatusSnapshot, LocalIpcHandle, PairedDeviceWithStatus,
    default_daemon_ipc_path, start_local_ipc_server,
};
pub use media_broker::{
    ActiveMediaSessionHandle, DEFAULT_APPROVAL_TIMEOUT, MediaDisplayMode, MediaPipelineFactory,
    MediaSessionBroker, MediaSessionLaunchSpec, PendingMediaApprovalSnapshot,
    UnavailableMediaFactory,
};

pub fn import_legacy_peer_dir(
    old: &std::path::Path,
    host: &std::path::Path,
    client: &std::path::Path,
) -> Result<(), String> {
    prismlink_plugin_core::acl::import_desktop_dir(old, host, client).map_err(|e| e.to_string())
}

/// Extension hook allowing custom plugin IPC actions to be routed into `PeerDaemon`.
#[async_trait]
pub trait PluginIpcRouter: Send + Sync {
    async fn handle_plugin_action(
        &self,
        plugin_id: &str,
        action: &str,
        params: serde_json::Value,
    ) -> DaemonIpcResponse;
}

pub struct PeerDaemonOptions {
    pub collaboration_enabled_override: Option<bool>,
    pub data_dir: PathBuf,
    pub device_name: String,
    pub platform: PlatformOs,
    pub bind_addr: SocketAddr,
    pub ipc_path: Option<PathBuf>,
    pub supports_remote_host: bool,
    pub android_host_tier: AndroidHostTier,
    pub media_factory: Option<Arc<dyn MediaPipelineFactory>>,
    pub ring_handler: Option<Arc<dyn RingDeviceHandler>>,
    pub clipboard_applier: Option<Arc<dyn OsClipboardApplier>>,
    pub clipboard_enabled: bool,
    pub clipboard_in_app_only: bool,
    pub clipboard_lan_auto_fetch_mb: u32,
    pub clipboard_cache_max_bytes: u64,
    pub file_save_dir: Option<PathBuf>,
    pub file_rate_limit_mbps: u32,
    pub url_handler: Option<Arc<dyn UrlShareHandler>>,
    pub notification_bridge: Option<Arc<dyn NotificationPlatformBridge>>,
    pub media_bridge: Option<Arc<dyn MediaPlatformBridge>>,
    pub touchpad_bridge: Option<Arc<dyn TouchpadPlatformBridge>>,
    pub remotefs_root: Option<PathBuf>,
    pub remotefs_allow_delete: bool,
    pub commands_whitelist: Option<CommandWhitelist>,
    pub approval_timeout: Duration,
    pub config_path: Option<PathBuf>,
    pub discovery_mdns: bool,
    pub discovery_tailscale: bool,
}

impl PeerDaemonOptions {
    pub fn for_data_dir(data_dir: PathBuf, device_name: impl Into<String>) -> Self {
        Self {
            data_dir,
            collaboration_enabled_override: None,
            device_name: device_name.into(),
            platform: current_platform_os(),
            bind_addr: SocketAddr::from(([0, 0, 0, 0], DEFAULT_PEER_TCP_PORT)),
            ipc_path: None,
            supports_remote_host: true,
            android_host_tier: AndroidHostTier::None,
            media_factory: None,
            ring_handler: None,
            clipboard_applier: None,
            clipboard_enabled: true,
            clipboard_in_app_only: false,
            clipboard_lan_auto_fetch_mb: 4,
            clipboard_cache_max_bytes: CLIPBOARD_DEFAULT_LRU_MAX_BYTES,
            file_save_dir: None,
            file_rate_limit_mbps: 0,
            url_handler: None,
            notification_bridge: None,
            media_bridge: None,
            touchpad_bridge: None,
            remotefs_root: None,
            remotefs_allow_delete: false,
            commands_whitelist: None,
            approval_timeout: DEFAULT_APPROVAL_TIMEOUT,
            config_path: None,
            discovery_mdns: true,
            discovery_tailscale: true,
        }
    }
}

pub fn current_platform_os() -> PlatformOs {
    #[cfg(target_os = "linux")]
    {
        PlatformOs::Linux
    }
    #[cfg(target_os = "windows")]
    {
        PlatformOs::Windows
    }
    #[cfg(target_os = "macos")]
    {
        PlatformOs::Macos
    }
    #[cfg(target_os = "android")]
    {
        PlatformOs::Android
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "windows",
        target_os = "macos",
        target_os = "android"
    )))]
    {
        PlatformOs::Unspecified
    }
}

/// Top-level PrismLink 2.0 persistent user-session Peer Daemon.
pub struct PeerDaemon {
    core: Arc<ControlPlaneCore>,
    telemetry: Arc<TelemetryPlugin>,
    clipboard: Arc<ClipboardPlugin>,
    fileshare: Arc<FileSharePlugin>,
    notification: Arc<NotificationPlugin>,
    media: Arc<MediaControlPlugin>,
    touchpad: Arc<TouchpadPlugin>,
    remotefs: Arc<RemoteFsPlugin>,
    commands: Arc<RemoteCommandsPlugin>,
    migration_report: MigrationReport,
    listen_addr: SocketAddr,
    config_path: Option<PathBuf>,
    default_file_save_dir: PathBuf,
    // None while disabled. A fresh epoch also invalidates queued IPC from a previous process.
    clipboard_epoch: tokio::sync::watch::Sender<Option<u64>>,
    discovery_mdns: std::sync::atomic::AtomicBool,
    discovery_tailscale: std::sync::atomic::AtomicBool,
    ipc_events_tx: tokio::sync::broadcast::Sender<DaemonIpcEvent>,
    server_task: tokio::task::JoinHandle<()>,
    _ipc_handle: Option<LocalIpcHandle>,
    plugin_ipc_router: RwLock<Option<Arc<dyn PluginIpcRouter>>>,
}

impl PeerDaemon {
    /// Start the unified user-session daemon:
    /// 1. Loads or migrates `device_identity.key` + `paired_devices.toml` from `v0.2.x`.
    /// 2. Registers `core.telemetry` on `PluginBus` (more P0/P1 plugins register via `register_plugin`).
    /// 3. Starts the single-port TLS 1.3 ALPN listener (`prismlink-ctrl/2` + `prismlink-bulk/2`).
    /// 4. Optionally starts the local user-session IPC server (`0600` Unix socket / Windows token).
    /// 5. Keeps the Media Plane strictly asleep (`constructed_count() == 0`) until authorized demand!
    pub async fn start(opts: PeerDaemonOptions) -> Result<Arc<Self>, DaemonError> {
        let (identity, trust_store, migration_report) = migrate_v02_config_dir(&opts.data_dir)?;
        let paired_devices_path = migration_report.paired_devices_path.clone();
        let trust_store = Arc::new(RwLock::new(trust_store));
        let connections = Arc::new(PeerConnectionTable::new());
        let bulk_tokens = Arc::new(BulkTokenRegistry::new());
        let bulk_transport = Arc::new(TlsBulkStreamTransport::new(identity.clone()));

        let plugin_ctx = Arc::new(PluginContext::new(
            identity.node_id(),
            opts.device_name.clone(),
            Arc::clone(&trust_store),
            connections.clone(),
            Arc::clone(&bulk_tokens),
            Some(bulk_transport),
        ));
        let plugin_bus = Arc::new(PluginBus::new(plugin_ctx));

        let initial_telemetry = DeviceTelemetrySnapshot {
            online: true,
            remote_host_ready: opts.supports_remote_host,
            android_host_tier: opts.android_host_tier,
            ..Default::default()
        };
        let ring_handler = opts
            .ring_handler
            .unwrap_or_else(|| Arc::new(NoopRingHandler));
        let telemetry = Arc::new(TelemetryPlugin::new(initial_telemetry, ring_handler));
        plugin_bus.register(Arc::clone(&telemetry));

        let clip_cache_dir = opts.data_dir.join("clipboard_cache");
        let clip_applier = opts
            .clipboard_applier
            .unwrap_or_else(|| Arc::new(NoopClipboardApplier));
        let clipboard = Arc::new(ClipboardPlugin::new(
            clip_cache_dir,
            opts.clipboard_cache_max_bytes,
            clip_applier,
        )?);
        clipboard.set_global_enabled(opts.clipboard_enabled);
        clipboard.set_global_policy(opts.clipboard_in_app_only, opts.clipboard_lan_auto_fetch_mb);
        plugin_bus.register(Arc::clone(&clipboard));

        let default_file_save_dir = opts.data_dir.join("received_files");
        let save_dir = opts
            .file_save_dir
            .unwrap_or_else(|| default_file_save_dir.clone());
        let url_handler = opts
            .url_handler
            .unwrap_or_else(|| Arc::new(NoopUrlShareHandler));
        let fileshare = Arc::new(FileSharePlugin::new(
            save_dir,
            opts.file_rate_limit_mbps,
            url_handler,
        )?);
        plugin_bus.register(Arc::clone(&fileshare));

        let notif_bridge = opts
            .notification_bridge
            .unwrap_or_else(|| Arc::new(NoopNotificationBridge));
        let notification = Arc::new(NotificationPlugin::new(notif_bridge));
        plugin_bus.register(Arc::clone(&notification));

        let media_bridge = opts
            .media_bridge
            .unwrap_or_else(|| Arc::new(NoopMediaBridge));
        let media = Arc::new(MediaControlPlugin::new(media_bridge));
        plugin_bus.register(Arc::clone(&media));

        // P1 extension plugins (strictly default-disabled in PerPeerAcl until explicitly opted in!)
        let touchpad_bridge = opts
            .touchpad_bridge
            .unwrap_or_else(|| Arc::new(NoopTouchpadBridge));
        let touchpad = Arc::new(TouchpadPlugin::new(touchpad_bridge));
        plugin_bus.register(Arc::clone(&touchpad));

        let remotefs_root = opts
            .remotefs_root
            .unwrap_or_else(|| opts.data_dir.join("shared_fs"));
        let remotefs = Arc::new(RemoteFsPlugin::new(
            remotefs_root,
            opts.remotefs_allow_delete,
        )?);
        plugin_bus.register(Arc::clone(&remotefs));

        let commands = Arc::new(match opts.commands_whitelist {
            Some(wl) => RemoteCommandsPlugin::new(wl),
            None => RemoteCommandsPlugin::load_or_empty(&opts.data_dir.join("commands.toml")),
        });
        plugin_bus.register(Arc::clone(&commands));

        let factory = opts
            .media_factory
            .unwrap_or_else(|| Arc::new(UnavailableMediaFactory));
        let media_broker = Arc::new(MediaSessionBroker::with_timeout(
            factory,
            Arc::clone(&trust_store),
            opts.approval_timeout,
        ));

        let core = Arc::new(ControlPlaneCore::new(
            identity,
            ControlPlaneConfig {
                device_name: opts.device_name,
                platform: opts.platform,
                supports_remote_host: opts.supports_remote_host,
                android_host_tier: opts.android_host_tier,
                paired_devices_path,
            },
            trust_store,
            connections,
            plugin_bus,
            bulk_tokens,
            media_broker,
        ));

        if opts.ipc_path.is_some() {
            return Err(DaemonError::Ipc(
                "use PeerDaemon::start_with_ipc(opts, ipc_path) when binding a local IPC socket"
                    .into(),
            ));
        }

        let enabled = opts
            .collaboration_enabled_override
            .unwrap_or(!opts.data_dir.join("collaboration.paused").try_exists()?);
        core.enabled
            .store(enabled, std::sync::atomic::Ordering::Release);
        let (listen_addr, server_task) = core.bind_and_spawn(opts.bind_addr).await?;

        let discovery_mdns = opts.discovery_mdns;
        let discovery_tailscale = opts.discovery_tailscale;
        let clipboard_enabled = opts.clipboard_enabled;
        let config_path = opts.config_path;
        let (ipc_events_tx, _) = tokio::sync::broadcast::channel(64);

        // Forward PluginUiEvents onto the local IPC event broadcast channel for instant push.
        {
            let mut ui_rx = core.plugin_bus.context().subscribe_ui_events();
            let ev_tx = ipc_events_tx.clone();
            tokio::spawn(async move {
                loop {
                    match ui_rx.recv().await {
                        Ok(ev) => {
                            use prismlink_plugin_core::PluginUiEvent;
                            let mapped = match ev {
                                PluginUiEvent::PeerConnected { .. }
                                | PluginUiEvent::PeerDisconnected { .. }
                                | PluginUiEvent::TelemetryUpdated { .. } => {
                                    Some(DaemonIpcEvent::PeersChanged)
                                }
                                PluginUiEvent::ClipboardItemAdded { .. } => {
                                    Some(DaemonIpcEvent::ClipboardChanged)
                                }
                                PluginUiEvent::FileShareProgress { .. }
                                | PluginUiEvent::UrlOrTextShared { .. } => {
                                    Some(DaemonIpcEvent::InboxChanged)
                                }
                                PluginUiEvent::NotificationReceived { .. }
                                | PluginUiEvent::NotificationDismissed { .. }
                                | PluginUiEvent::NotificationOpenRemoteRequested { .. } => {
                                    Some(DaemonIpcEvent::NotificationChanged)
                                }
                                PluginUiEvent::MediaStateUpdated { .. } => {
                                    Some(DaemonIpcEvent::MediaChanged)
                                }
                                PluginUiEvent::RingRequested { .. } => None,
                            };
                            if let Some(ipc_ev) = mapped {
                                let _ = ev_tx.send(ipc_ev);
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                            let _ = ev_tx.send(DaemonIpcEvent::PeersChanged);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
            });
        }

        let daemon = Arc::new(Self {
            core,
            telemetry,
            clipboard,
            fileshare,
            notification,
            media,
            touchpad,
            remotefs,
            commands,
            migration_report,
            listen_addr,
            config_path,
            default_file_save_dir,
            clipboard_epoch: tokio::sync::watch::Sender::new(clipboard_enabled.then(rand::random)),
            discovery_mdns: std::sync::atomic::AtomicBool::new(discovery_mdns),
            discovery_tailscale: std::sync::atomic::AtomicBool::new(discovery_tailscale),
            ipc_events_tx,
            server_task,
            _ipc_handle: None,
            plugin_ipc_router: RwLock::new(None),
        });

        Self::start_maintenance(&daemon);
        Ok(daemon)
    }

    /// Start the daemon AND bind a local user-session IPC server cleanly.
    pub async fn start_with_ipc(
        mut opts: PeerDaemonOptions,
        ipc_path: PathBuf,
    ) -> Result<(Arc<Self>, LocalIpcHandle), DaemonError> {
        opts.ipc_path = None;
        let daemon = Self::start(opts).await?;
        let ipc_handle = start_local_ipc_server(ipc_path, Arc::clone(&daemon) as _).await?;
        Ok((daemon, ipc_handle))
    }

    pub fn set_plugin_ipc_router(&self, router: Arc<dyn PluginIpcRouter>) {
        *self.plugin_ipc_router.write().unwrap() = Some(router);
    }

    pub fn register_plugin<P: PeerPlugin + 'static>(&self, plugin: Arc<P>) {
        self.core.plugin_bus.register(plugin);
    }

    pub fn device_id(&self) -> DeviceId {
        self.core.identity.node_id()
    }

    pub fn listen_addr(&self) -> SocketAddr {
        self.listen_addr
    }

    pub fn migration_report(&self) -> &MigrationReport {
        &self.migration_report
    }

    pub fn plugin_bus(&self) -> &Arc<PluginBus> {
        &self.core.plugin_bus
    }

    pub fn telemetry(&self) -> &Arc<TelemetryPlugin> {
        &self.telemetry
    }

    pub fn clipboard(&self) -> &Arc<ClipboardPlugin> {
        &self.clipboard
    }

    pub fn clipboard_enabled(&self) -> bool {
        self.clipboard_epoch.borrow().is_some()
    }

    pub fn emit_ipc_event(&self, ev: DaemonIpcEvent) {
        let _ = self.ipc_events_tx.send(ev);
    }

    pub fn discovery_mdns_enabled(&self) -> bool {
        self.discovery_mdns
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn discovery_tailscale_enabled(&self) -> bool {
        self.discovery_tailscale
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Hot-reload `daemon.toml` from disk and apply runtime settings (clipboard policy,
    /// file save directory & rate limit, discovery toggles, device display name).
    pub fn reload_config(&self) -> Result<DaemonConfig, DaemonError> {
        let Some(ref path) = self.config_path else {
            return Err(DaemonError::Ipc(
                "daemon has no config_path configured for reload".into(),
            ));
        };
        let cfg = DaemonConfig::load_from_path(path)?;
        cfg.validate().map_err(DaemonError::Ipc)?;
        self.clipboard_epoch.send_if_modified(|epoch| {
            self.clipboard.set_global_enabled(cfg.clipboard_enabled);
            if epoch.is_some() == cfg.clipboard_enabled {
                return false;
            }
            *epoch = cfg.clipboard_enabled.then(rand::random);
            true
        });
        self.clipboard
            .set_global_policy(cfg.clipboard_in_app_only, cfg.clipboard_lan_auto_fetch_mb);
        let save_dir = if cfg.file_save_dir.trim().is_empty() {
            self.default_file_save_dir.clone()
        } else {
            PathBuf::from(cfg.file_save_dir.trim())
        };
        self.fileshare
            .reconfigure(Some(save_dir), cfg.file_rate_limit_mbps)?;
        self.discovery_mdns
            .store(cfg.discovery_mdns, std::sync::atomic::Ordering::Release);
        self.discovery_tailscale.store(
            cfg.discovery_tailscale,
            std::sync::atomic::Ordering::Release,
        );
        if !cfg.device_name.trim().is_empty() && cfg.device_name != self.core.device_name() {
            self.core.set_device_name(cfg.device_name.clone());
        }
        self.core.name_change_notify.notify_one();
        self.core.trigger_reconnect_all();
        self.emit_ipc_event(DaemonIpcEvent::ConfigReloaded);
        Ok(cfg)
    }

    pub fn fileshare(&self) -> &Arc<FileSharePlugin> {
        &self.fileshare
    }

    pub fn notification(&self) -> &Arc<NotificationPlugin> {
        &self.notification
    }

    pub fn media(&self) -> &Arc<MediaControlPlugin> {
        &self.media
    }

    pub fn touchpad(&self) -> &Arc<TouchpadPlugin> {
        &self.touchpad
    }

    pub fn remotefs(&self) -> &Arc<RemoteFsPlugin> {
        &self.remotefs
    }

    pub fn commands(&self) -> &Arc<RemoteCommandsPlugin> {
        &self.commands
    }

    pub fn trust_store(&self) -> &Arc<RwLock<DeviceTrustStore>> {
        &self.core.trust_store
    }

    pub fn connections(&self) -> &Arc<PeerConnectionTable> {
        &self.core.connections
    }

    pub fn media_broker(&self) -> &Arc<MediaSessionBroker> {
        &self.core.media_broker
    }

    pub fn issue_pairing_pin(&self) -> String {
        self.core.issue_pairing_pin()
    }

    pub async fn connect_to_peer(
        &self,
        addr: SocketAddr,
        expected_peer_id: Option<DeviceId>,
        pairing_pin: Option<String>,
        via_relay: bool,
    ) -> Result<(DeviceId, ConnectPeerOutcome), DaemonError> {
        self.core
            .connect_to_peer(addr, expected_peer_id, pairing_pin, via_relay)
            .await
    }

    pub async fn request_open_media_session(
        &self,
        peer_id: DeviceId,
        req: OpenMediaSessionRequest,
        timeout: Duration,
    ) -> Result<OpenMediaSessionResponse, DaemonError> {
        self.core
            .connections
            .request_open_media_session(peer_id, req, timeout)
            .await
    }

    pub async fn close_remote_media_session(
        &self,
        peer_id: DeviceId,
        media_session_id: u64,
        reason: impl Into<String>,
    ) -> Result<(), DaemonError> {
        self.core
            .connections
            .send_control_envelope(
                peer_id,
                prismlink_protocol::proto::ControlEnvelope {
                    payload: Some(
                        prismlink_protocol::proto::control_envelope::Payload::CloseMediaSession(
                            prismlink_protocol::proto::CloseMediaSession {
                                media_session_id,
                                reason: reason.into(),
                            },
                        ),
                    ),
                },
            )
            .await
    }

    pub fn status_snapshot(&self) -> DaemonStatusSnapshot {
        DaemonStatusSnapshot {
            pairing_generation: self.core.pairing_generation(),
            clipboard_epoch: *self.clipboard_epoch.borrow(),
            collaboration_enabled: self.core.enabled(),
            device_id: self.device_id().to_string(),
            device_name: self.core.device_name(),
            listen_addr: self.listen_addr.to_string(),
            connected_peer_count: self.core.connections.connected_count(),
            active_media_sessions: self.core.media_broker.active_session_count(),
            media_sessions_constructed_total: self.core.media_broker.constructed_count(),
            supported_plugins: self.core.plugin_bus.supported_plugin_ids(),
        }
    }

    pub fn list_paired_devices_with_status(&self) -> Vec<PairedDeviceWithStatus> {
        let store = self.core.trust_store.read().unwrap();
        let connected_map: std::collections::HashMap<DeviceId, bool> = self
            .core
            .connections
            .connected_peers()
            .into_iter()
            .map(|p| (p.device_id, p.via_relay))
            .collect();
        let tele_map = self.telemetry.all_peer_snapshots();

        store
            .list()
            .into_iter()
            .map(|rec| {
                let via_relay = connected_map.get(&rec.device_id).copied();
                let connected = via_relay.is_some();
                PairedDeviceWithStatus {
                    last_dial_error: if connected {
                        None
                    } else {
                        self.core.last_dial_error(&rec.device_id)
                    },
                    record: rec.clone(),
                    connected,
                    via_relay: via_relay.unwrap_or(false),
                    telemetry: tele_map.get(&rec.device_id).cloned(),
                }
            })
            .collect()
    }

    pub fn rename_peer(
        &self,
        device_id: DeviceId,
        alias: Option<String>,
    ) -> Result<PairedDeviceRecord, DaemonError> {
        let mut store = self.core.trust_store.write().unwrap();
        let _lock = self.core.lock_policy(&mut store)?;
        let mut next = store.clone();
        if next.get(&device_id).is_some_and(|r| r.revoked) {
            return Err(DaemonError::Auth("device revoked".into()));
        }
        let updated = next
            .set_custom_alias(&device_id, alias)
            .ok_or_else(|| DaemonError::Auth(format!("unknown paired device {device_id}")))?;
        next.save_to_path(&self.core.config.paired_devices_path)?;
        *store = next;
        Ok(updated)
    }

    pub fn set_local_device_name(&self, name: String) -> Result<String, DaemonError> {
        let clean: String = name
            .trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect();
        if clean.is_empty() {
            return Err(DaemonError::Ipc("device name cannot be empty".into()));
        }
        // Persist to disk FIRST under cross-process lock so corrupt/unreadable daemon.toml
        // is never wiped with defaults, concurrent writers never clobber each other, and
        // in-memory state never diverges from disk on persistence failure.
        if let Some(ref cfg_path) = self.config_path {
            let _lock = DaemonConfig::lock_for_path(cfg_path)?;
            let mut cfg = if cfg_path.try_exists()? {
                DaemonConfig::load_from_path(cfg_path)?
            } else {
                DaemonConfig::default()
            };
            cfg.device_name = clean.clone();
            cfg.validate().map_err(DaemonError::Ipc)?;
            cfg.save_to_path(cfg_path)?;
        }
        self.core.set_device_name(clean.clone());
        self.core.name_change_notify.notify_one();
        self.emit_ipc_event(DaemonIpcEvent::ConfigReloaded);
        Ok(clean)
    }

    pub fn trigger_reconnect_all(&self) {
        self.core.trigger_reconnect_all();
    }

    pub fn update_peer_acl(
        &self,
        device_id: DeviceId,
        acl: PerPeerAcl,
    ) -> Result<PairedDeviceRecord, DaemonError> {
        let mut store = self.core.trust_store.write().unwrap();
        let _lock = self.core.lock_policy(&mut store)?;
        let mut next = store.clone();
        if next.get(&device_id).is_some_and(|r| r.revoked) {
            return Err(DaemonError::Auth("device revoked".into()));
        }
        let updated = next
            .update_acl(&device_id, acl)
            .ok_or_else(|| DaemonError::Auth(format!("unknown paired device {device_id}")))?;
        next.save_to_path(&self.core.config.paired_devices_path)?;
        *store = next;
        drop(store);
        self.enforce_peer_policy(device_id, &updated.acl);
        self.core.media_sync_notify.notify_one();
        Ok(updated)
    }

    pub fn matches_active_pairing_pin(&self, candidate: &str) -> bool {
        self.core.matches_active_pairing_pin(candidate)
    }

    pub fn revoke_peer(&self, device_id: DeviceId) -> Result<PairedDeviceRecord, DaemonError> {
        let revoked = {
            let mut store = self.core.trust_store.write().unwrap();
            let _lock = self.core.lock_policy(&mut store)?;
            let mut next = store.clone();
            let revoked = next
                .revoke(&device_id)
                .ok_or_else(|| DaemonError::Auth(format!("unknown paired device {device_id}")))?;
            next.save_to_path(&self.core.config.paired_devices_path)?;
            if let Some(dir) = self.core.config.paired_devices_path.parent()
                && let Err(err) =
                    prismlink_plugin_core::acl::purge_legacy_authorized_client(dir, &device_id)
            {
                tracing::warn!(%device_id, %err, "failed to purge revoked peer from authorized_clients.toml");
            }
            *store = next;
            revoked
        };
        // Release trust_store write lock BEFORE tearing down sessions, sockets, and pending tokens
        self.cancel_access(device_id);
        Ok(revoked)
    }

    async fn handle_builtin_p0_action(
        &self,
        plugin_id: &str,
        action: &str,
        params: &serde_json::Value,
    ) -> Option<DaemonIpcResponse> {
        let ctx = self.plugin_bus().context();
        match (plugin_id, action) {
            (PLUGIN_ID_CLIPBOARD, "list") => Some(DaemonIpcResponse::Ok {
                data: serde_json::to_value(self.clipboard.history_snapshot()).unwrap_or_default(),
            }),
            (PLUGIN_ID_CLIPBOARD, "apply_item") => {
                let item_id = params["item_id"].as_str().unwrap_or("");
                match self.clipboard.apply_item(ctx, item_id).await {
                    Ok(bytes_len) => {
                        self.emit_ipc_event(DaemonIpcEvent::ClipboardChanged);
                        Some(DaemonIpcResponse::Ok {
                            data: serde_json::json!({ "applied": true, "bytes_len": bytes_len }),
                        })
                    }
                    Err(e) => Some(DaemonIpcResponse::Error {
                        message: e.to_string(),
                    }),
                }
            }
            (PLUGIN_ID_CLIPBOARD, "delete_item") => {
                let item_id = params["item_id"].as_str().unwrap_or("");
                let deleted = self.clipboard.delete_item(item_id);
                if deleted {
                    self.emit_ipc_event(DaemonIpcEvent::ClipboardChanged);
                }
                Some(DaemonIpcResponse::Ok {
                    data: serde_json::json!({ "deleted": deleted }),
                })
            }
            (PLUGIN_ID_CLIPBOARD, "clear_history") => {
                let include_pinned = params["include_pinned"].as_bool().unwrap_or(false);
                let removed = self.clipboard.clear_history(include_pinned);
                if removed > 0 {
                    self.emit_ipc_event(DaemonIpcEvent::ClipboardChanged);
                }
                Some(DaemonIpcResponse::Ok {
                    data: serde_json::json!({ "removed": removed }),
                })
            }
            (PLUGIN_ID_CLIPBOARD, "toggle_pin") => {
                let item_id = params["item_id"].as_str().unwrap_or("");
                match self.clipboard.toggle_pin(item_id) {
                    Some(pinned) => {
                        self.emit_ipc_event(DaemonIpcEvent::ClipboardChanged);
                        Some(DaemonIpcResponse::Ok {
                            data: serde_json::json!({ "pinned": pinned }),
                        })
                    }
                    None => Some(DaemonIpcResponse::Error {
                        message: format!("unknown clipboard item {item_id}"),
                    }),
                }
            }
            (PLUGIN_ID_CLIPBOARD, "read_current") => {
                let epoch = *self.clipboard_epoch.borrow();
                if epoch.is_none()
                    || (params.get("clipboard_epoch").is_some()
                        && params["clipboard_epoch"].as_u64() != epoch)
                {
                    return Some(DaemonIpcResponse::Ok {
                        data: serde_json::Value::Null,
                    });
                }
                if let Some(item) = self.clipboard.latest_os_applied_item() {
                    let blake3_hex = prismlink_plugin_core::hex_encode_32(&item.blake3_hash);
                    if params["if_none_match_blake3"].as_str() == Some(blake3_hex.as_str()) {
                        return Some(DaemonIpcResponse::Ok {
                            data: serde_json::json!({
                                "unchanged": true,
                                "blake3_hex": blake3_hex,
                            }),
                        });
                    }
                    let bytes_opt = if let Some(ref txt) = item.inline_text {
                        Some(txt.as_bytes().to_vec())
                    } else if let Some(ref bid) = item.blob_id {
                        self.clipboard.get_cached_blob(bid)
                    } else {
                        None
                    };
                    // Announce only metadata. Fetching the body must go through the
                    // current policy again, even for previously announced offers.
                    if params["offer_only"].as_bool() == Some(true) {
                        let data = bytes_opt.map_or(serde_json::Value::Null, |bytes| {
                            serde_json::json!({
                                "mime_type": item.mime_type,
                                "byte_len": bytes.len(),
                                "blake3_hex": blake3_hex,
                                "sha256": prismlink_media_common::sha256_bytes(&bytes),
                            })
                        });
                        return Some(DaemonIpcResponse::Ok { data });
                    }
                    let (data_b64, payload_path) = match bytes_opt {
                        Some(ref b) if b.len() > 8 * 1024 * 1024 => {
                            match stage_clipboard_bridge_payload(b) {
                                Ok(p) => (None, Some(p.to_string_lossy().into_owned())),
                                Err(e) => {
                                    return Some(DaemonIpcResponse::Error { message: e });
                                }
                            }
                        }
                        Some(b) => (Some(encode_base64_std(&b)), None),
                        None => (None, None),
                    };
                    Some(DaemonIpcResponse::Ok {
                        data: serde_json::json!({
                            "item_id": item.item_id,
                            "kind": item.kind,
                            "mime_type": item.mime_type,
                            "byte_len": item.byte_len,
                            "blake3_hex": blake3_hex,
                            "data_base64": data_b64,
                            "payload_path": payload_path,
                        }),
                    })
                } else {
                    Some(DaemonIpcResponse::Ok {
                        data: serde_json::Value::Null,
                    })
                }
            }
            (PLUGIN_ID_CLIPBOARD, "write_current") => {
                let mut policy = self.clipboard_epoch.subscribe();
                let epoch = *policy.borrow();
                if epoch.is_none()
                    || (params.get("clipboard_epoch").is_some()
                        && params["clipboard_epoch"].as_u64() != epoch)
                {
                    return Some(DaemonIpcResponse::Error {
                        message: "clipboard sync is disabled or policy changed".into(),
                    });
                }
                let mime = params["mime_type"]
                    .as_str()
                    .unwrap_or("text/plain;charset=utf-8");
                let kind = if mime.starts_with("image/") {
                    prismlink_media_common::ClipboardItemKind::Image
                } else {
                    prismlink_media_common::ClipboardItemKind::Text
                };
                let bytes_res = if let Some(text) = params["text"].as_str() {
                    Ok(text.as_bytes().to_vec())
                } else if let Some(b64) = params["data_base64"].as_str() {
                    decode_base64_std(b64)
                } else if let Some(path_str) = params["payload_path"].as_str() {
                    read_and_unlink_staged_clipboard_payload(path_str)
                } else {
                    Err("missing text, data_base64, or payload_path".to_owned())
                };
                match bytes_res {
                    Ok(bytes) => match tokio::select! {
                        biased;
                        _ = policy.changed() => return Some(DaemonIpcResponse::Error {
                            message: "clipboard policy changed".into(),
                        }),
                        result = self.clipboard.apply_bridged_content(kind, &bytes) => result,
                    } {
                        Ok(()) => Some(DaemonIpcResponse::Ok {
                            data: serde_json::json!({ "applied": true }),
                        }),
                        Err(e) => Some(DaemonIpcResponse::Error {
                            message: e.to_string(),
                        }),
                    },
                    Err(e) => Some(DaemonIpcResponse::Error { message: e }),
                }
            }
            (PLUGIN_ID_CLIPBOARD, "suppress_text") => {
                let text = params["text"].as_str().unwrap_or("");
                self.clipboard.suppress_local_text(text);
                Some(DaemonIpcResponse::Ok {
                    data: serde_json::json!({ "suppressed": true }),
                })
            }
            (PLUGIN_ID_CLIPBOARD, "push_text") => {
                if !self.clipboard_enabled() {
                    return Some(DaemonIpcResponse::Error {
                        message: "clipboard sync is disabled".into(),
                    });
                }
                let text = params["text"].as_str().unwrap_or("");
                let apply_to_os = params["apply_to_os"].as_bool().unwrap_or(false);
                // Broadcast/ingest FIRST so `apply_bridged_content`'s remote anti-loop lock
                // does not suppress our own local push from history & peer broadcast.
                let res = match self
                    .clipboard
                    .broadcast_local_text(ctx, text, &ClipboardOsMetadata::default())
                    .await
                {
                    Ok(res) => res,
                    Err(e) => {
                        return Some(DaemonIpcResponse::Error {
                            message: e.to_string(),
                        });
                    }
                };
                if apply_to_os
                    && let Err(e) = self
                        .clipboard
                        .apply_bridged_content(
                            prismlink_media_common::ClipboardItemKind::Text,
                            text.as_bytes(),
                        )
                        .await
                {
                    return Some(DaemonIpcResponse::Error {
                        message: e.to_string(),
                    });
                }
                Some(DaemonIpcResponse::Ok {
                    data: serde_json::json!({ "status": format!("{res:?}"), "applied": apply_to_os }),
                })
            }
            (PLUGIN_ID_CLIPBOARD, "fetch_blob") => {
                let peer_str = params["device_id"].as_str().unwrap_or("");
                let item_id = params["item_id"].as_str().unwrap_or("");
                let apply = params["apply_to_os"].as_bool().unwrap_or(true);
                match ipc::parse_device_id(peer_str) {
                    Ok(pid) => match self
                        .clipboard
                        .fetch_blob_from_peer(ctx, pid, item_id, apply)
                        .await
                    {
                        Ok(bytes) => Some(DaemonIpcResponse::Ok {
                            data: serde_json::json!({ "bytes_len": bytes.len() }),
                        }),
                        Err(e) => Some(DaemonIpcResponse::Error {
                            message: e.to_string(),
                        }),
                    },
                    Err(e) => Some(DaemonIpcResponse::Error {
                        message: e.to_string(),
                    }),
                }
            }
            (PLUGIN_ID_FILESHARE, "share_url") => {
                let peer_str = params["device_id"].as_str().unwrap_or("");
                let content = params["content"].as_str().unwrap_or("");
                let title = params["title"].as_str().unwrap_or("");
                let is_url = params["is_url"].as_bool().unwrap_or(true);
                let auto_open = params["auto_open"].as_bool().unwrap_or(false);
                match ipc::parse_device_id(peer_str) {
                    Ok(pid) => match self
                        .fileshare
                        .share_url_or_text(ctx, pid, is_url, content, title, auto_open)
                        .await
                    {
                        Ok(share_id) => Some(DaemonIpcResponse::Ok {
                            data: serde_json::json!({ "share_id": share_id }),
                        }),
                        Err(e) => Some(DaemonIpcResponse::Error {
                            message: e.to_string(),
                        }),
                    },
                    Err(e) => Some(DaemonIpcResponse::Error {
                        message: e.to_string(),
                    }),
                }
            }
            (PLUGIN_ID_NOTIFICATION, "list") => Some(DaemonIpcResponse::Ok {
                data: serde_json::to_value(self.notification.list_notifications())
                    .unwrap_or_default(),
            }),
            (PLUGIN_ID_NOTIFICATION, "dismiss") => {
                let peer_str = params["device_id"].as_str().unwrap_or("");
                let notif_key = params["notif_key"].as_str().unwrap_or("");
                match ipc::parse_device_id(peer_str) {
                    Ok(pid) => match self
                        .notification
                        .dismiss_notification(ctx, pid, notif_key)
                        .await
                    {
                        Ok(()) => Some(DaemonIpcResponse::Ok {
                            data: serde_json::json!({ "dismissed": true }),
                        }),
                        Err(e) => Some(DaemonIpcResponse::Error {
                            message: e.to_string(),
                        }),
                    },
                    Err(e) => Some(DaemonIpcResponse::Error {
                        message: e.to_string(),
                    }),
                }
            }
            (PLUGIN_ID_NOTIFICATION, "reply") => {
                let peer_str = params["device_id"].as_str().unwrap_or("");
                let notif_key = params["notif_key"].as_str().unwrap_or("");
                let action_id = params["action_id"].as_str().unwrap_or("");
                let reply_text = params["reply_text"].as_str().unwrap_or("");
                match ipc::parse_device_id(peer_str) {
                    Ok(pid) => match self
                        .notification
                        .reply_notification(ctx, pid, notif_key, action_id, reply_text)
                        .await
                    {
                        Ok(()) => Some(DaemonIpcResponse::Ok {
                            data: serde_json::json!({ "sent": true }),
                        }),
                        Err(e) => Some(DaemonIpcResponse::Error {
                            message: e.to_string(),
                        }),
                    },
                    Err(e) => Some(DaemonIpcResponse::Error {
                        message: e.to_string(),
                    }),
                }
            }
            (PLUGIN_ID_NOTIFICATION, "open_remote") => {
                let peer_str = params["device_id"].as_str().unwrap_or("");
                let notif_key = params["notif_key"].as_str().unwrap_or("");
                let package_name = params["package_name"].as_str().unwrap_or("");
                let prefer_virtual = params["prefer_virtual_display"].as_bool().unwrap_or(true);
                let vw = params["virtual_width"].as_u64().unwrap_or(1080) as u32;
                let vh = params["virtual_height"].as_u64().unwrap_or(2400) as u32;
                let vdpi = params["virtual_dpi"].as_u64().unwrap_or(420) as u32;
                match ipc::parse_device_id(peer_str) {
                    Ok(pid) => match self
                        .notification
                        .open_notification_in_remote(
                            ctx,
                            pid,
                            notif_key,
                            package_name,
                            prefer_virtual,
                            vw,
                            vh,
                            vdpi,
                        )
                        .await
                    {
                        Ok(()) => Some(DaemonIpcResponse::Ok {
                            data: serde_json::json!({ "requested": true }),
                        }),
                        Err(e) => Some(DaemonIpcResponse::Error {
                            message: e.to_string(),
                        }),
                    },
                    Err(e) => Some(DaemonIpcResponse::Error {
                        message: e.to_string(),
                    }),
                }
            }
            (PLUGIN_ID_FILESHARE, "pending") => Some(DaemonIpcResponse::Ok {
                data: serde_json::json!(self.pending_files()),
            }),
            (PLUGIN_ID_FILESHARE, "resolve" | "send_file") => {
                Some(ipc_result(self.handle_file(action, params).await))
            }
            (PLUGIN_ID_MEDIA, "list") => Some(DaemonIpcResponse::Ok {
                data: serde_json::to_value(self.media.visible_peer_states(ctx)).unwrap_or_default(),
            }),
            (PLUGIN_ID_MEDIA, "control") => {
                let peer_str = params["device_id"].as_str().unwrap_or("");
                let cmd = params["command"].as_str().unwrap_or("");
                let act = match cmd {
                    "play" => MediaControlAction::Play,
                    "pause" => MediaControlAction::Pause,
                    "mute" => MediaControlAction::Mute,
                    "unmute" => MediaControlAction::Unmute,
                    "play_pause" => MediaControlAction::PlayPause,
                    "next" => MediaControlAction::Next,
                    "previous" => MediaControlAction::Previous,
                    "seek" => MediaControlAction::Seek(params["position_ms"].as_u64().unwrap_or(0)),
                    "set_volume" => MediaControlAction::SetVolume(
                        params["volume_pct"].as_u64().unwrap_or(50) as u32,
                    ),
                    "toggle_mute" => MediaControlAction::ToggleMute,
                    _ => {
                        return Some(DaemonIpcResponse::Error {
                            message: format!("unknown media control command '{cmd}'"),
                        });
                    }
                };
                match ipc::parse_device_id(peer_str) {
                    Ok(pid) => {
                        let res = if let Some(player) = params["player_id"].as_str() {
                            self.media.send_control_to(ctx, pid, player, act).await
                        } else {
                            self.media.send_control(ctx, pid, act).await
                        };
                        match res {
                            Ok(()) => Some(DaemonIpcResponse::Ok {
                                data: serde_json::json!({ "sent": true, "confirmed": true }),
                            }),
                            Err(e) => Some(DaemonIpcResponse::Error {
                                message: e.to_string(),
                            }),
                        }
                    }
                    Err(e) => Some(DaemonIpcResponse::Error {
                        message: e.to_string(),
                    }),
                }
            }
            _ => None,
        }
    }
}

fn ipc_result(result: Result<serde_json::Value, DaemonError>) -> DaemonIpcResponse {
    match result {
        Ok(data) => DaemonIpcResponse::Ok { data },
        Err(e) => DaemonIpcResponse::Error {
            message: e.to_string(),
        },
    }
}

fn encode_base64_std(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn clipboard_bridge_staging_dir() -> PathBuf {
    ipc::default_daemon_ipc_path()
        .parent()
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("clipboard-bridge-staging")
}

fn stage_clipboard_bridge_payload(bytes: &[u8]) -> Result<PathBuf, String> {
    use std::io::Write;
    const MAX_STAGED_BYTES: usize = 64 * 1024 * 1024;
    if bytes.len() > MAX_STAGED_BYTES {
        return Err(format!(
            "clipboard payload ({} bytes) exceeds 64 MiB limit",
            bytes.len()
        ));
    }
    let dir = clipboard_bridge_staging_dir();
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("failed to create clipboard staging dir: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let pid = std::process::id();
    let nonce = rand::random::<u64>();
    let path = dir.join(format!("daemon-clip-{pid}-{seq}-{nonce:016x}.bin"));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = opts
        .open(&path)
        .map_err(|e| format!("failed to open staged clipboard file: {e}"))?;
    file.write_all(bytes)
        .and_then(|()| file.flush())
        .map_err(|e| {
            let _ = std::fs::remove_file(&path);
            format!("failed to write staged clipboard file: {e}")
        })?;
    Ok(path)
}

/// Read and immediately unlink a staged clipboard bridge payload (>8 MiB ..= 64 MiB)
/// written by the local Host process inside the user-private `clipboard-bridge-staging` dir.
fn read_and_unlink_staged_clipboard_payload(path_str: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    const MAX_STAGED_BYTES: u64 = 64 * 1024 * 1024;
    let staging_dir = clipboard_bridge_staging_dir();
    let canon_dir = std::fs::canonicalize(&staging_dir)
        .map_err(|e| format!("clipboard staging dir unavailable: {e}"))?;
    let candidate = std::path::Path::new(path_str);
    if !candidate.is_absolute() {
        return Err("staged clipboard path must be absolute".into());
    }
    let file_name = candidate
        .file_name()
        .ok_or_else(|| "staged clipboard path missing file name".to_owned())?;
    let expected_parent = candidate
        .parent()
        .and_then(|p| std::fs::canonicalize(p).ok());
    if expected_parent.as_deref() != Some(canon_dir.as_path()) {
        return Err("staged clipboard path escapes private staging directory".into());
    }
    let safe_path = canon_dir.join(file_name);
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW);
    }
    let file = opts
        .open(&safe_path)
        .map_err(|e| format!("failed to open staged clipboard file: {e}"))?;
    let meta = match file.metadata() {
        Ok(m) => m,
        Err(e) => {
            drop(file);
            let _ = std::fs::remove_file(&safe_path);
            return Err(format!("failed to stat staged clipboard file: {e}"));
        }
    };
    if !meta.is_file() {
        drop(file);
        let _ = std::fs::remove_file(&safe_path);
        return Err("staged clipboard path must be a regular file".into());
    }
    if meta.len() > MAX_STAGED_BYTES {
        let len = meta.len();
        drop(file);
        let _ = std::fs::remove_file(&safe_path);
        return Err(format!(
            "staged clipboard payload ({len} bytes) exceeds 64 MiB limit"
        ));
    }
    let mut buf = Vec::with_capacity((meta.len() as usize).min(1024 * 1024));
    let read_res = file.take(MAX_STAGED_BYTES + 1).read_to_end(&mut buf);
    let _ = std::fs::remove_file(&safe_path);
    read_res.map_err(|e| format!("failed to read staged clipboard payload: {e}"))?;
    if buf.len() as u64 > MAX_STAGED_BYTES {
        return Err("staged clipboard payload exceeded 64 MiB limit".into());
    }
    Ok(buf)
}

fn decode_base64_std(input: &str) -> Result<Vec<u8>, String> {
    let mut vals = Vec::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_whitespace() {
            continue;
        }
        if b == b'=' {
            vals.push(64u8);
            continue;
        }
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err("invalid base64 character".into()),
        };
        vals.push(v);
    }
    if !vals.len().is_multiple_of(4) {
        return Err("invalid base64 length".into());
    }
    let mut out = Vec::with_capacity((vals.len() / 4) * 3);
    for chunk in vals.as_chunks::<4>().0 {
        if chunk[0] == 64 || chunk[1] == 64 {
            return Err("invalid base64 padding".into());
        }
        out.push((chunk[0] << 2) | (chunk[1] >> 4));
        if chunk[2] != 64 {
            out.push((chunk[1] << 4) | (chunk[2] >> 2));
            if chunk[3] != 64 {
                out.push((chunk[2] << 6) | chunk[3]);
            }
        }
    }
    Ok(out)
}

impl Drop for PeerDaemon {
    fn drop(&mut self) {
        self.core.pause();
        self.server_task.abort();
        self.core.connections.disconnect_all();
    }
}

#[async_trait]
impl DaemonIpcHandler for PeerDaemon {
    fn subscribe_events(&self) -> Option<tokio::sync::broadcast::Receiver<DaemonIpcEvent>> {
        Some(self.ipc_events_tx.subscribe())
    }

    async fn handle(&self, req: DaemonIpcRequest) -> DaemonIpcResponse {
        match req {
            DaemonIpcRequest::SetCollaboration { enabled } => {
                let res = self
                    .set_collaboration_enabled(enabled)
                    .map(|_| serde_json::json!(self.status_snapshot()));
                if res.is_ok() {
                    self.emit_ipc_event(DaemonIpcEvent::PeersChanged);
                }
                ipc_result(res)
            }
            DaemonIpcRequest::SubscribeEvents => DaemonIpcResponse::Error {
                message: "SubscribeEvents must be handled by the streaming IPC loop".into(),
            },
            DaemonIpcRequest::ConnectPeer {
                tcp_addr,
                pairing_pin,
                expected_device_id,
            } => ipc_result(
                self.connect_ipc(tcp_addr, pairing_pin, expected_device_id)
                    .await,
            ),
            DaemonIpcRequest::GetStatus => DaemonIpcResponse::Ok {
                data: serde_json::to_value(self.status_snapshot()).unwrap_or_default(),
            },
            DaemonIpcRequest::ListPairedDevices => DaemonIpcResponse::Ok {
                data: serde_json::to_value(self.list_paired_devices_with_status())
                    .unwrap_or_default(),
            },
            DaemonIpcRequest::IssuePairingPin if !self.core.enabled() => DaemonIpcResponse::Error {
                message: "collaboration is paused".into(),
            },
            DaemonIpcRequest::IssuePairingPin => {
                let Some((pin, generation)) = self.core.issue_invitation() else {
                    return DaemonIpcResponse::Error {
                        message: "device policy unavailable".into(),
                    };
                };
                self.emit_ipc_event(DaemonIpcEvent::PairingGenerationChanged);
                DaemonIpcResponse::Ok {
                    data: serde_json::json!({ "pin": pin, "ttl_secs": 60, "pairing_generation":generation }),
                }
            }
            DaemonIpcRequest::UpdatePeerAcl { device_id, acl } => {
                match ipc::parse_device_id(&device_id).and_then(|id| self.update_peer_acl(id, acl))
                {
                    Ok(rec) => {
                        self.emit_ipc_event(DaemonIpcEvent::PeersChanged);
                        DaemonIpcResponse::Ok {
                            data: serde_json::to_value(rec).unwrap_or_default(),
                        }
                    }
                    Err(e) => DaemonIpcResponse::Error {
                        message: e.to_string(),
                    },
                }
            }
            DaemonIpcRequest::RevokePeer { device_id } => {
                match ipc::parse_device_id(&device_id).and_then(|id| self.revoke_peer(id)) {
                    Ok(rec) => {
                        self.emit_ipc_event(DaemonIpcEvent::PeersChanged);
                        DaemonIpcResponse::Ok {
                            data: serde_json::to_value(rec).unwrap_or_default(),
                        }
                    }
                    Err(e) => DaemonIpcResponse::Error {
                        message: e.to_string(),
                    },
                }
            }
            DaemonIpcRequest::RenamePeer { device_id, alias } => {
                match ipc::parse_device_id(&device_id).and_then(|id| self.rename_peer(id, alias)) {
                    Ok(rec) => {
                        self.emit_ipc_event(DaemonIpcEvent::PeersChanged);
                        DaemonIpcResponse::Ok {
                            data: serde_json::to_value(rec).unwrap_or_default(),
                        }
                    }
                    Err(e) => DaemonIpcResponse::Error {
                        message: e.to_string(),
                    },
                }
            }
            DaemonIpcRequest::SetLocalDeviceName { name } => match self.set_local_device_name(name)
            {
                Ok(saved) => {
                    self.emit_ipc_event(DaemonIpcEvent::ConfigReloaded);
                    DaemonIpcResponse::Ok {
                        data: serde_json::json!({ "device_name": saved }),
                    }
                }
                Err(e) => DaemonIpcResponse::Error {
                    message: e.to_string(),
                },
            },
            DaemonIpcRequest::ReloadConfig => match self.reload_config() {
                Ok(cfg) => DaemonIpcResponse::Ok {
                    data: serde_json::to_value(cfg).unwrap_or_default(),
                },
                Err(e) => DaemonIpcResponse::Error {
                    message: e.to_string(),
                },
            },
            DaemonIpcRequest::ReconnectAll => {
                self.trigger_reconnect_all();
                DaemonIpcResponse::Ok {
                    data: serde_json::json!({ "triggered": true }),
                }
            }
            DaemonIpcRequest::RingPeer {
                device_id,
                duration_secs,
                stop,
            } => match ipc::parse_device_id(&device_id) {
                Ok(id) => match self
                    .telemetry
                    .ring_peer(
                        self.plugin_bus().context(),
                        id,
                        duration_secs,
                        "default",
                        stop,
                    )
                    .await
                {
                    Ok(seq) => DaemonIpcResponse::Ok {
                        data: serde_json::json!({ "seq": seq }),
                    },
                    Err(e) => DaemonIpcResponse::Error {
                        message: e.to_string(),
                    },
                },
                Err(e) => DaemonIpcResponse::Error {
                    message: e.to_string(),
                },
            },
            DaemonIpcRequest::ListPendingApprovals => DaemonIpcResponse::Ok {
                data: serde_json::to_value(self.media_broker().list_pending_approvals())
                    .unwrap_or_default(),
            },
            DaemonIpcRequest::ResolveMediaApproval {
                request_id,
                approved,
            } => {
                let resolved = self.media_broker().resolve_approval(request_id, approved);
                DaemonIpcResponse::Ok {
                    data: serde_json::json!({ "resolved": resolved }),
                }
            }
            DaemonIpcRequest::PluginAction {
                plugin_id,
                action,
                params,
            } => {
                if let Some(resp) = self
                    .handle_builtin_p0_action(&plugin_id, &action, &params)
                    .await
                {
                    return resp;
                }
                let router = self.plugin_ipc_router.read().unwrap().clone();
                if let Some(r) = router {
                    r.handle_plugin_action(&plugin_id, &action, params).await
                } else {
                    DaemonIpcResponse::Error {
                        message: format!(
                            "no plugin IPC router registered for {plugin_id}.{action}"
                        ),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use prismlink_plugin_core::{IncomingRemotePolicy, PairedDeviceRecord, hex_encode_32};
    use prismlink_protocol::proto::{MediaDisplayModeProto, OpenMediaSessionStatus};

    use super::*;

    struct CountingMediaHandle {
        session_id: u64,
        live_counter: Arc<AtomicUsize>,
    }

    impl ActiveMediaSessionHandle for CountingMediaHandle {
        fn session_id(&self) -> u64 {
            self.session_id
        }
        fn host_udp_port(&self) -> u16 {
            48991
        }
        fn assigned_display_id(&self) -> u32 {
            7
        }
    }

    impl Drop for CountingMediaHandle {
        fn drop(&mut self) {
            self.live_counter.fetch_sub(1, Ordering::AcqRel);
        }
    }

    struct MockMediaFactory {
        live_counter: Arc<AtomicUsize>,
        screen_locked: Arc<AtomicBool>,
    }

    #[async_trait]
    impl MediaPipelineFactory for MockMediaFactory {
        async fn open_session(
            &self,
            spec: MediaSessionLaunchSpec,
        ) -> Result<Box<dyn ActiveMediaSessionHandle>, DaemonError> {
            self.live_counter.fetch_add(1, Ordering::AcqRel);
            Ok(Box::new(CountingMediaHandle {
                session_id: spec.media_session_id,
                live_counter: Arc::clone(&self.live_counter),
            }))
        }

        fn is_screen_locked(&self) -> bool {
            self.screen_locked.load(Ordering::Acquire)
        }
    }

    async fn confirm_offers(d: Arc<PeerDaemon>, peer: DeviceId, n: usize) {
        tokio::time::timeout(Duration::from_secs(6), async {
            let mut accepted = 0;
            while accepted < n {
                for offer in d.pending_files() {
                    assert_eq!(offer.device_id, peer.to_string());
                    d.resolve_file(peer, offer.transfer_id.parse().unwrap(), true)
                        .unwrap();
                    accepted += 1;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }

    fn temp_dir(tag: &str) -> PathBuf {
        // Keep path short so Unix socket `sun_path[104]` never overflows on macOS `$TMPDIR`.
        std::env::temp_dir().join(format!(
            "pl-{tag}-{}-{:04x}",
            std::process::id(),
            rand::random::<u16>()
        ))
    }

    #[tokio::test]
    async fn persistent_control_plane_idle_zero_capture_acl_tiers_and_teardown() {
        let dir_a = temp_dir("a");
        let dir_b = temp_dir("b");
        let live_media = Arc::new(AtomicUsize::new(0));
        let locked = Arc::new(AtomicBool::new(false));

        let mut opts_a = PeerDaemonOptions::for_data_dir(dir_a.clone(), "Desktop-A");
        opts_a.bind_addr = "127.0.0.1:0".parse().unwrap();
        opts_a.media_factory = Some(Arc::new(MockMediaFactory {
            live_counter: Arc::clone(&live_media),
            screen_locked: Arc::clone(&locked),
        }));
        opts_a.approval_timeout = Duration::from_secs(5);

        let mut opts_b = PeerDaemonOptions::for_data_dir(dir_b.clone(), "Phone-B");
        opts_b.bind_addr = "127.0.0.1:0".parse().unwrap();

        let daemon_a = PeerDaemon::start(opts_a).await.unwrap();
        let daemon_b = PeerDaemon::start(opts_b).await.unwrap();

        // Pair B -> A using 6-digit one-time PIN
        let pin = daemon_a.issue_pairing_pin();
        let (peer_a_id, outcome) = daemon_b
            .connect_to_peer(daemon_a.listen_addr(), None, Some(pin), false)
            .await
            .unwrap();
        assert_eq!(peer_a_id, daemon_a.device_id());
        assert_eq!(outcome, ConnectPeerOutcome::Connected);

        // Wait briefly for telemetry handshake
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(daemon_a.connections().connected_count(), 1);
        assert_eq!(daemon_b.connections().connected_count(), 1);

        // INVARIANT 1: Idle persistent control plane MUST construct ZERO media capture pipelines!
        assert_eq!(daemon_a.media_broker().constructed_count(), 0);
        assert_eq!(live_media.load(Ordering::Acquire), 0);

        // INVARIANT 2: Default policy is `Ask` -> opening media waits for operator approval
        let b_clone = Arc::clone(&daemon_b);
        let a_id = daemon_a.device_id();
        let open_task = tokio::spawn(async move {
            b_clone
                .request_open_media_session(
                    a_id,
                    OpenMediaSessionRequest {
                        request_id: 101,
                        display_mode: MediaDisplayModeProto::MediaDisplayModePhysical as i32,
                        virtual_width: 0,
                        virtual_height: 0,
                        virtual_dpi: 0,
                        notification_key: String::new(),
                        target_package: String::new(),
                        request_audio: true,
                    },
                    Duration::from_secs(3),
                )
                .await
                .unwrap()
        });

        // Wait until pending approval appears on A, then approve using server-minted approval ID
        let mut approval_id = None;
        for _ in 0..20 {
            let pending = daemon_a.media_broker().list_pending_approvals();
            if let Some(first) = pending.first() {
                approval_id = Some(first.request_id);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            daemon_a
                .media_broker()
                .resolve_approval(approval_id.expect("expected pending approval"), true)
        );
        let resp = open_task.await.unwrap();
        assert_eq!(resp.status, OpenMediaSessionStatus::Approved as i32);
        assert_eq!(daemon_a.media_broker().constructed_count(), 1);
        assert_eq!(live_media.load(Ordering::Acquire), 1);

        // INVARIANT 3: Closing media session drops handle & returns GPU/capture usage to 0!
        daemon_b
            .close_remote_media_session(a_id, resp.media_session_id, "done")
            .await
            .unwrap();
        for _ in 0..20 {
            if live_media.load(Ordering::Acquire) == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(live_media.load(Ordering::Acquire), 0);
        assert_eq!(daemon_a.media_broker().active_session_count(), 0);

        // INVARIANT 4: Switching PerPeerAcl to `Deny` immediately blocks remote control
        let deny_acl = PerPeerAcl {
            incoming_remote_control: IncomingRemotePolicy::Deny,
            ..Default::default()
        };
        daemon_a
            .update_peer_acl(daemon_b.device_id(), deny_acl)
            .unwrap();
        let denied = daemon_b
            .request_open_media_session(
                a_id,
                OpenMediaSessionRequest {
                    request_id: 102,
                    display_mode: MediaDisplayModeProto::MediaDisplayModePhysical as i32,
                    ..Default::default()
                },
                Duration::from_secs(2),
            )
            .await
            .unwrap();
        assert_eq!(denied.status, OpenMediaSessionStatus::DeniedByAcl as i32);
        assert_eq!(daemon_a.media_broker().constructed_count(), 1);

        // INVARIANT 5: Switching to `Unattended` + locked screen on Virtual notification deep-link
        // returns `LockedNeedsPhysicalUnlock` (Risk #2 policy).
        let unatt_acl = PerPeerAcl {
            incoming_remote_control: IncomingRemotePolicy::Unattended,
            ..Default::default()
        };
        daemon_a
            .update_peer_acl(daemon_b.device_id(), unatt_acl)
            .unwrap();
        locked.store(true, Ordering::Release);
        let locked_resp = daemon_b
            .request_open_media_session(
                a_id,
                OpenMediaSessionRequest {
                    request_id: 103,
                    display_mode: MediaDisplayModeProto::MediaDisplayModeVirtual as i32,
                    virtual_width: 1080,
                    virtual_height: 2400,
                    virtual_dpi: 420,
                    notification_key: "0|com.chat|42".into(),
                    target_package: "com.chat".into(),
                    request_audio: true,
                },
                Duration::from_secs(2),
            )
            .await
            .unwrap();
        assert_eq!(
            locked_resp.status,
            OpenMediaSessionStatus::LockedNeedsPhysicalUnlock as i32
        );

        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[tokio::test]
    async fn simultaneous_bidirectional_dial_converges_to_single_connection() {
        // Run multiple fresh identity pairs to exercise both `id_a > id_b` and `id_a < id_b`
        // tie-breaking directions and catch any simultaneous-open cross-cancellation races.
        for round in 0..8 {
            let dir_a = temp_dir(&format!("collide-a-{round}"));
            let dir_b = temp_dir(&format!("collide-b-{round}"));

            let mut opts_a = PeerDaemonOptions::for_data_dir(dir_a.clone(), "Peer-A");
            opts_a.bind_addr = "127.0.0.1:0".parse().unwrap();
            let mut opts_b = PeerDaemonOptions::for_data_dir(dir_b.clone(), "Peer-B");
            opts_b.bind_addr = "127.0.0.1:0".parse().unwrap();

            let daemon_a = PeerDaemon::start(opts_a).await.unwrap();
            let daemon_b = PeerDaemon::start(opts_b).await.unwrap();

            // Pre-trust each other (simulating already-paired peers waking up on the same LAN)
            let id_a = daemon_a.device_id();
            let id_b = daemon_b.device_id();
            let pk_a = daemon_a.core.identity.public_key_bytes();
            let pk_b = daemon_b.core.identity.public_key_bytes();
            daemon_a
                .trust_store()
                .write()
                .unwrap()
                .upsert(PairedDeviceRecord {
                    device_id: id_b,
                    ed25519_pubkey_hex: hex_encode_32(&pk_b),
                    display_name: "Peer-B".into(),
                    custom_alias: None,
                    platform_os: "android".into(),
                    paired_at_unix: 1,
                    last_seen_unix: 1,
                    revoked: false,
                    trust_source: "test".into(),
                    addresses: vec!["127.0.0.1".into()],
                    tcp_port: daemon_b.listen_addr().port(),
                    acl: PerPeerAcl::default(),
                });
            daemon_b
                .trust_store()
                .write()
                .unwrap()
                .upsert(PairedDeviceRecord {
                    device_id: id_a,
                    ed25519_pubkey_hex: hex_encode_32(&pk_a),
                    display_name: "Peer-A".into(),
                    custom_alias: None,
                    platform_os: "linux".into(),
                    paired_at_unix: 1,
                    last_seen_unix: 1,
                    revoked: false,
                    trust_source: "test".into(),
                    addresses: vec!["127.0.0.1".into()],
                    tcp_port: daemon_a.listen_addr().port(),
                    acl: PerPeerAcl::default(),
                });

            for d in [&daemon_a, &daemon_b] {
                d.trust_store()
                    .read()
                    .unwrap()
                    .save_to_path(&d.core.config.paired_devices_path)
                    .unwrap();
            }
            let (res_ab, res_ba) = tokio::join!(
                daemon_a.connect_to_peer(daemon_b.listen_addr(), Some(id_b), None, false),
                daemon_b.connect_to_peer(daemon_a.listen_addr(), Some(id_a), None, false)
            );
            let (_, _out_ab) = res_ab.unwrap();
            let (_, _out_ba) = res_ba.unwrap();

            let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
            while daemon_a.connections().connected_count() != 1
                || daemon_b.connections().connected_count() != 1
            {
                assert!(
                    tokio::time::Instant::now() < deadline,
                    "round {round}: peers failed to converge to 1 connection (a={}, b={})",
                    daemon_a.connections().connected_count(),
                    daemon_b.connections().connected_count()
                );
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            // Wait briefly so any closing loser-socket EOF drains; surviving socket must stay up!
            tokio::time::sleep(Duration::from_millis(80)).await;
            assert_eq!(daemon_a.connections().connected_count(), 1);
            assert_eq!(daemon_b.connections().connected_count(), 1);

            // Ringing works over the single converged connection!
            daemon_a
                .telemetry()
                .ring_peer(daemon_a.plugin_bus().context(), id_b, 5, "ping", false)
                .await
                .unwrap();

            let _ = std::fs::remove_dir_all(&dir_a);
            let _ = std::fs::remove_dir_all(&dir_b);
        }
    }

    #[tokio::test]
    async fn local_ipc_server_and_client_roundtrip() {
        let dir = temp_dir("ipc");
        let sock_path = dir.join("d.sock");
        let mut opts = PeerDaemonOptions::for_data_dir(dir.clone(), "IPC-Node");
        opts.bind_addr = "127.0.0.1:0".parse().unwrap();

        let (daemon, _ipc_guard) = PeerDaemon::start_with_ipc(opts, sock_path.clone())
            .await
            .unwrap();
        let client = DaemonIpcClient::new(&sock_path);

        let status = client.call(&DaemonIpcRequest::GetStatus).await.unwrap();
        match status {
            DaemonIpcResponse::Ok { data } => {
                assert_eq!(data["device_id"], daemon.device_id().to_string());
                assert_eq!(data["media_sessions_constructed_total"], 0);
            }
            DaemonIpcResponse::Error { message } => panic!("unexpected IPC error: {message}"),
        }

        let pin_resp = client
            .call(&DaemonIpcRequest::IssuePairingPin)
            .await
            .unwrap();
        match pin_resp {
            DaemonIpcResponse::Ok { data } => {
                assert_eq!(data["pin"].as_str().unwrap().len(), 6);
                let id = data["pairing_generation"].as_str().unwrap();
                assert_eq!(id.len(), 32);
                assert_eq!(
                    daemon.status_snapshot().pairing_generation.as_deref(),
                    Some(id)
                );
                daemon.issue_pairing_pin();
                assert_ne!(
                    daemon.status_snapshot().pairing_generation.as_deref(),
                    Some(id)
                );
            }
            DaemonIpcResponse::Error { message } => panic!("unexpected IPC error: {message}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn m2_e2e_clipboard_bulk_image_and_four_parallel_files_zero_hol_blocking() {
        let dir_a = temp_dir("m2-a");
        let dir_b = temp_dir("m2-b");

        let mut opts_a = PeerDaemonOptions::for_data_dir(dir_a.clone(), "Desktop-M2");
        opts_a.bind_addr = "127.0.0.1:0".parse().unwrap();
        let mut opts_b = PeerDaemonOptions::for_data_dir(dir_b.clone(), "Phone-M2");
        opts_b.bind_addr = "127.0.0.1:0".parse().unwrap();

        let daemon_a = PeerDaemon::start(opts_a).await.unwrap();
        let daemon_b = PeerDaemon::start(opts_b).await.unwrap();

        let pin = daemon_a.issue_pairing_pin();
        daemon_b
            .connect_to_peer(daemon_a.listen_addr(), None, Some(pin), false)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;

        for (local, peer) in [(&daemon_a, &daemon_b), (&daemon_b, &daemon_a)] {
            local
                .update_peer_acl(
                    peer.device_id(),
                    PerPeerAcl {
                        allow_clipboard: true,
                        ..Default::default()
                    },
                )
                .unwrap();
        }
        // 1. Clipboard V2 image copy on A -> metadata + <15KB thumbnail on control plane ->
        //    B fetches original lossless PNG on demand over parallel `prismlink-bulk/2`!
        let mut img = Vec::new();
        {
            // Minimal valid 2x2 PNG using raw image crate via media-common's BMP/PNG support
            let bmp: [u8; 70] = [
                b'B', b'M', 70, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0, // BITMAPFILEHEADER
                40, 0, 0, 0, 2, 0, 0, 0, 2, 0, 0, 0, 1, 0, 24,
                0, // BITMAPINFOHEADER 2x2 24bpp
                0, 0, 0, 0, 16, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xFF,
                0x00, 0x00, 0x00, 0xFF, 0x00, 0, 0, // Row 0 (padded to 8B)
                0x00, 0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0, // Row 1 (padded to 8B)
            ];
            img.extend_from_slice(&bmp);
        }
        let ingest = daemon_a
            .clipboard()
            .broadcast_local_image(
                daemon_a.plugin_bus().context(),
                &img,
                &ClipboardOsMetadata::default(),
            )
            .await
            .unwrap();
        let item_id = match ingest {
            prismlink_media_common::LocalClipboardV2Ingest::Accepted(item) => item.item_id,
            other => panic!("expected Accepted image, got {other:?}"),
        };

        // Wait for thumbnail sync on B
        for _ in 0..30 {
            if daemon_b
                .clipboard()
                .history_snapshot()
                .iter()
                .any(|i| i.item_id == item_id)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let fetched_png = daemon_b
            .clipboard()
            .fetch_blob_from_peer(
                daemon_b.plugin_bus().context(),
                daemon_a.device_id(),
                &item_id,
                false,
            )
            .await
            .unwrap();
        assert!(fetched_png.starts_with(b"\x89PNG\r\n\x1a\n"));

        // 2. Blast 4 parallel 512 KiB file transfers over `prismlink-bulk/2` (B -> A) while
        //    concurrently verifying control-plane Ping stays ultra-responsive (zero HOL blocking)!
        let mut src_files = Vec::new();
        for idx in 0..4usize {
            let p = dir_b.join(format!("parallel-{idx}.bin"));
            let data = vec![(idx as u8).wrapping_mul(53).wrapping_add(7); 512 * 1024];
            std::fs::write(&p, &data).unwrap();
            src_files.push((p, data));
        }
        let a_id = daemon_a.device_id();
        let mut tasks = Vec::new();
        for (idx, (path, _)) in src_files.iter().enumerate() {
            let db = Arc::clone(&daemon_b);
            let p = path.clone();
            tasks.push(tokio::spawn(async move {
                db.fileshare()
                    .send_file_to_peer(
                        db.plugin_bus().context(),
                        a_id,
                        &p,
                        Some("batch_dir"),
                        idx as u32,
                        4,
                    )
                    .await
                    .unwrap()
            }));
        }

        let approvals = tokio::spawn(confirm_offers(daemon_a.clone(), daemon_b.device_id(), 4));
        // Control plane telemetry / ring check during active 4-stream bulk blast
        let t0 = std::time::Instant::now();
        daemon_b
            .telemetry()
            .ring_peer(daemon_b.plugin_bus().context(), a_id, 3, "hol-check", false)
            .await
            .unwrap();
        let ctrl_send_ms = t0.elapsed().as_millis();
        assert!(
            ctrl_send_ms < 50,
            "control plane send took {ctrl_send_ms}ms during 4-stream bulk transfer"
        );

        approvals.await.unwrap();
        for t in tasks {
            t.await.unwrap();
        }
        // Verify all 4 files landed on A with exact byte contents!
        let recv_dir = dir_a.join("received_files").join("batch_dir");
        for _ in 0..40 {
            let ok_count = (0..4)
                .filter(|idx| recv_dir.join(format!("parallel-{idx}.bin")).is_file())
                .count();
            if ok_count == 4 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        for (idx, (_, expected_data)) in src_files.iter().enumerate() {
            let landed = std::fs::read(recv_dir.join(format!("parallel-{idx}.bin"))).unwrap();
            assert_eq!(landed, *expected_data);
        }

        // 3. Dangerous URL scheme rejected even before hitting wire
        assert!(
            daemon_b
                .fileshare()
                .share_url_or_text(
                    daemon_b.plugin_bus().context(),
                    a_id,
                    true,
                    "javascript:alert(1)",
                    "bad",
                    true,
                )
                .await
                .is_err()
        );

        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[tokio::test]
    async fn m4_e2e_notification_deeplink_virtual_display_and_lockscreen_fallback() {
        use prismlink_plugin_core::{IncomingRemotePolicy, build_notification_sync_msg};
        use prismlink_protocol::proto::{MediaDisplayModeProto, OpenMediaSessionStatus};
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

        struct MockAndroidVirtualDisplayHandle {
            id: u64,
            display_id: u32,
            drops: Arc<AtomicUsize>,
        }
        impl ActiveMediaSessionHandle for MockAndroidVirtualDisplayHandle {
            fn session_id(&self) -> u64 {
                self.id
            }
            fn host_udp_port(&self) -> u16 {
                49200
            }
            fn assigned_display_id(&self) -> u32 {
                self.display_id
            }
        }
        impl Drop for MockAndroidVirtualDisplayHandle {
            fn drop(&mut self) {
                self.drops.fetch_add(1, Ordering::AcqRel);
            }
        }

        struct MockAndroidMediaFactory {
            screen_locked: Arc<AtomicBool>,
            launched_keys: Arc<std::sync::Mutex<Vec<(String, String, u32)>>>,
            drops: Arc<AtomicUsize>,
        }
        #[async_trait]
        impl MediaPipelineFactory for MockAndroidMediaFactory {
            async fn open_session(
                &self,
                spec: MediaSessionLaunchSpec,
            ) -> Result<Box<dyn ActiveMediaSessionHandle>, DaemonError> {
                let assigned_did = match spec.display_mode {
                    MediaDisplayMode::Virtual { .. } => 7,
                    MediaDisplayMode::Physical => 0,
                };
                if let Some(key) = spec.notification_key {
                    self.launched_keys.lock().unwrap().push((
                        key,
                        spec.target_package.unwrap_or_default(),
                        assigned_did,
                    ));
                }
                Ok(Box::new(MockAndroidVirtualDisplayHandle {
                    id: spec.media_session_id,
                    display_id: assigned_did,
                    drops: Arc::clone(&self.drops),
                }))
            }

            fn is_screen_locked(&self) -> bool {
                self.screen_locked.load(Ordering::Acquire)
            }
        }

        let dir_desktop = std::env::temp_dir().join(format!(
            "prismlink-m4-desktop-{}-{}",
            std::process::id(),
            rand::random::<u32>()
        ));
        let dir_phone = std::env::temp_dir().join(format!(
            "prismlink-m4-phone-{}-{}",
            std::process::id(),
            rand::random::<u32>()
        ));

        let screen_locked = Arc::new(AtomicBool::new(true));
        let launched_keys = Arc::new(std::sync::Mutex::new(Vec::new()));
        let drops = Arc::new(AtomicUsize::new(0));

        let mut opts_desktop =
            PeerDaemonOptions::for_data_dir(dir_desktop.clone(), "Linux Desktop");
        opts_desktop.bind_addr = "127.0.0.1:0".parse().unwrap();
        let desktop = PeerDaemon::start(opts_desktop).await.unwrap();

        let mut opts_phone = PeerDaemonOptions::for_data_dir(dir_phone.clone(), "Pixel 9 Root");
        opts_phone.bind_addr = "127.0.0.1:0".parse().unwrap();
        opts_phone.platform = PlatformOs::Android;
        opts_phone.android_host_tier = AndroidHostTier::Root;
        opts_phone.media_factory = Some(Arc::new(MockAndroidMediaFactory {
            screen_locked: Arc::clone(&screen_locked),
            launched_keys: Arc::clone(&launched_keys),
            drops: Arc::clone(&drops),
        }));
        let phone = PeerDaemon::start(opts_phone).await.unwrap();

        let pin = phone.issue_pairing_pin();
        desktop
            .connect_to_peer(
                phone.listen_addr(),
                Some(phone.device_id()),
                Some(pin),
                false,
            )
            .await
            .unwrap();

        desktop
            .update_peer_acl(
                phone.device_id(),
                PerPeerAcl {
                    allow_notifications: true,
                    ..Default::default()
                },
            )
            .unwrap();
        // Grant desktop Unattended incoming remote control on phone
        phone
            .update_peer_acl(
                desktop.device_id(),
                PerPeerAcl {
                    allow_notifications: true,
                    incoming_remote_control: IncomingRemotePolicy::Unattended,
                    ..Default::default()
                },
            )
            .unwrap();

        // 1. Phone broadcasts a chat notification -> Desktop receives it over persistent control plane
        let notif_msg = build_notification_sync_msg(
            "0|org.telegram.messenger|42".into(),
            "org.telegram.messenger".into(),
            "Telegram".into(),
            "Bob".into(),
            "Ready for demo?".into(),
            1_700_000_000_000,
            None,
            vec![],
            true,
        );
        phone
            .notification()
            .broadcast_notification(phone.plugin_bus().context(), &notif_msg)
            .await;

        for _ in 0..30 {
            if !desktop.notification().list_notifications().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(desktop.notification().list_notifications().len(), 1);
        assert_eq!(phone.media_broker().constructed_count(), 0);

        // 2. Desktop clicks notification while phone is credential-locked ->
        //    MUST receive LockedNeedsPhysicalUnlock with ZERO VirtualDisplay allocated!
        let deeplink_req = OpenMediaSessionRequest {
            request_id: 101,
            display_mode: MediaDisplayModeProto::MediaDisplayModeVirtual as i32,
            virtual_width: 1080,
            virtual_height: 2400,
            virtual_dpi: 420,
            notification_key: "0|org.telegram.messenger|42".into(),
            target_package: "org.telegram.messenger".into(),
            request_audio: true,
        };
        let locked_resp = desktop
            .request_open_media_session(
                phone.device_id(),
                deeplink_req.clone(),
                Duration::from_secs(3),
            )
            .await
            .unwrap();
        assert_eq!(
            locked_resp.status,
            OpenMediaSessionStatus::LockedNeedsPhysicalUnlock as i32
        );
        assert_eq!(phone.media_broker().constructed_count(), 0);

        // 3. Phone unlocked -> same deep-link request creates VirtualDisplay (display_id=7) & launches app!
        screen_locked.store(false, Ordering::Release);
        let ok_resp = desktop
            .request_open_media_session(
                phone.device_id(),
                OpenMediaSessionRequest {
                    request_id: 102,
                    ..deeplink_req
                },
                Duration::from_secs(3),
            )
            .await
            .unwrap();
        assert_eq!(ok_resp.status, OpenMediaSessionStatus::Approved as i32);
        assert_eq!(ok_resp.assigned_display_id, 7);
        assert_eq!(phone.media_broker().active_session_count(), 1);
        assert_eq!(
            *launched_keys.lock().unwrap(),
            vec![(
                "0|org.telegram.messenger|42".to_owned(),
                "org.telegram.messenger".to_owned(),
                7
            )]
        );

        // 4. Close remote media session -> VirtualDisplay handle dropped & resources freed!
        desktop
            .close_remote_media_session(phone.device_id(), ok_resp.media_session_id, "user closed")
            .await
            .unwrap();
        for _ in 0..30 {
            if phone.media_broker().active_session_count() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(phone.media_broker().active_session_count(), 0);
        assert_eq!(drops.load(Ordering::Acquire), 1);

        let _ = std::fs::remove_dir_all(&dir_desktop);
        let _ = std::fs::remove_dir_all(&dir_phone);
    }

    #[tokio::test]
    async fn security_audit_regressions_reverse_bulk_revoke_disconnect_and_cross_peer_isolation() {
        let dir_a = temp_dir("aud-a");
        let dir_b = temp_dir("aud-b");
        let dir_c = temp_dir("aud-c");

        let live_media = Arc::new(AtomicUsize::new(0));
        let locked = Arc::new(AtomicBool::new(false));

        let mut opts_a = PeerDaemonOptions::for_data_dir(dir_a.clone(), "Host-A");
        opts_a.bind_addr = "127.0.0.1:0".parse().unwrap();
        opts_a.media_factory = Some(Arc::new(MockMediaFactory {
            live_counter: Arc::clone(&live_media),
            screen_locked: Arc::clone(&locked),
        }));

        let mut opts_b = PeerDaemonOptions::for_data_dir(dir_b.clone(), "Peer-B");
        opts_b.bind_addr = "127.0.0.1:0".parse().unwrap();

        let mut opts_c = PeerDaemonOptions::for_data_dir(dir_c.clone(), "Peer-C");
        opts_c.bind_addr = "127.0.0.1:0".parse().unwrap();

        let daemon_a = PeerDaemon::start(opts_a).await.unwrap();
        let daemon_b = PeerDaemon::start(opts_b).await.unwrap();
        let daemon_c = PeerDaemon::start(opts_c).await.unwrap();

        // Pair B -> A and C -> A via PIN
        let pin_b = daemon_a.issue_pairing_pin();
        daemon_b
            .connect_to_peer(daemon_a.listen_addr(), None, Some(pin_b), false)
            .await
            .unwrap();
        let pin_c = daemon_a.issue_pairing_pin();
        daemon_c
            .connect_to_peer(daemon_a.listen_addr(), None, Some(pin_c), false)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;

        let approvals = tokio::spawn(confirm_offers(daemon_b.clone(), daemon_a.device_id(), 1));
        // 1. Reverse Bulk (Acceptor A -> Dialer B) MUST succeed using B's advertised listen_tcp_port!
        let rev_file = dir_a.join("reverse-from-acceptor.bin");
        let rev_data = vec![0x5Au8; 64 * 1024];
        std::fs::write(&rev_file, &rev_data).unwrap();
        daemon_a
            .fileshare()
            .send_file_to_peer(
                daemon_a.plugin_bus().context(),
                daemon_b.device_id(),
                &rev_file,
                None,
                0,
                1,
            )
            .await
            .unwrap();
        approvals.await.unwrap();
        let landed_b = dir_b
            .join("received_files")
            .join("reverse-from-acceptor.bin");
        for _ in 0..30 {
            if landed_b.is_file() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(std::fs::read(&landed_b).unwrap(), rev_data);

        // 2. Cross-peer CloseMediaSession isolation: Peer C MUST NOT be able to close Peer B's session!
        let unatt = PerPeerAcl {
            incoming_remote_control: IncomingRemotePolicy::Unattended,
            ..Default::default()
        };
        daemon_a
            .update_peer_acl(daemon_b.device_id(), unatt.clone())
            .unwrap();
        daemon_a
            .update_peer_acl(daemon_c.device_id(), unatt)
            .unwrap();
        let b_sess = daemon_b
            .request_open_media_session(
                daemon_a.device_id(),
                OpenMediaSessionRequest {
                    request_id: 77,
                    display_mode: MediaDisplayModeProto::MediaDisplayModePhysical as i32,
                    ..Default::default()
                },
                Duration::from_secs(3),
            )
            .await
            .unwrap();
        assert_eq!(b_sess.status, OpenMediaSessionStatus::Approved as i32);
        assert_eq!(live_media.load(Ordering::Acquire), 1);

        // Peer C attempts to close Peer B's media_session_id
        daemon_c
            .close_remote_media_session(daemon_a.device_id(), b_sess.media_session_id, "hijack")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            live_media.load(Ordering::Acquire),
            1,
            "Peer C MUST NOT be able to close Peer B's active media session"
        );

        // 3. Revoking Peer B on A MUST immediately disconnect B, drop B's media session, and block reconnect!
        let old_code = daemon_a.issue_pairing_pin();
        daemon_a.revoke_peer(daemon_b.device_id()).unwrap();
        assert!(!daemon_a.matches_active_pairing_pin(&old_code));
        for _ in 0..30 {
            if live_media.load(Ordering::Acquire) == 0
                && !daemon_a.connections().is_connected(&daemon_b.device_id())
                && !daemon_b.connections().is_connected(&daemon_a.device_id())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(live_media.load(Ordering::Acquire), 0);
        assert!(!daemon_a.connections().is_connected(&daemon_b.device_id()));
        assert!(!daemon_b.connections().is_connected(&daemon_a.device_id()));

        // Reconnect without PIN MUST fail on both sides (neither side auto-trusts a revoked peer!)
        assert!(
            daemon_b
                .connect_to_peer(
                    daemon_a.listen_addr(),
                    Some(daemon_a.device_id()),
                    None,
                    false
                )
                .await
                .is_err()
        );
        assert!(
            daemon_a
                .connect_to_peer(
                    daemon_b.listen_addr(),
                    Some(daemon_b.device_id()),
                    None,
                    false
                )
                .await
                .is_err()
        );

        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
        let _ = std::fs::remove_dir_all(&dir_c);
    }

    #[tokio::test]
    async fn rename_peer_and_local_device_name_survive_reconnect_and_reconnect_all_recovers() {
        let dir_a = temp_dir("rename-a");
        let dir_b = temp_dir("rename-b");
        let cfg_a = dir_a.join("daemon.toml");

        let mut opts_a = PeerDaemonOptions::for_data_dir(dir_a.clone(), "Initial-A");
        opts_a.bind_addr = "127.0.0.1:0".parse().unwrap();
        opts_a.config_path = Some(cfg_a.clone());

        let mut opts_b = PeerDaemonOptions::for_data_dir(dir_b.clone(), "Phone-B");
        opts_b.bind_addr = "127.0.0.1:0".parse().unwrap();

        let daemon_a = PeerDaemon::start(opts_a).await.unwrap();
        let daemon_b = PeerDaemon::start(opts_b).await.unwrap();

        let pin = daemon_a.issue_pairing_pin();
        daemon_b
            .connect_to_peer(daemon_a.listen_addr(), None, Some(pin), false)
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(80)).await;

        // Set custom alias for B on A and rename local device A
        let renamed = daemon_a
            .rename_peer(daemon_b.device_id(), Some("My Pixel".into()))
            .unwrap();
        assert_eq!(renamed.custom_alias.as_deref(), Some("My Pixel"));
        assert_eq!(renamed.effective_name(), "My Pixel");

        let new_local = daemon_a
            .set_local_device_name("Studio Linux".into())
            .unwrap();
        assert_eq!(new_local, "Studio Linux");
        assert_eq!(daemon_a.status_snapshot().device_name, "Studio Linux");
        let persisted_cfg = DaemonConfig::load_from_path(&cfg_a).unwrap();
        assert_eq!(persisted_cfg.device_name, "Studio Linux");

        // Disconnect and reconnect via trigger_reconnect_all; custom_alias must survive!
        daemon_a
            .connections()
            .disconnect_peer(&daemon_b.device_id());
        daemon_b
            .connections()
            .disconnect_peer(&daemon_a.device_id());
        daemon_a.trigger_reconnect_all();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        while !daemon_a.connections().is_connected(&daemon_b.device_id()) {
            assert!(
                tokio::time::Instant::now() < deadline,
                "trigger_reconnect_all should re-establish loopback peer connection"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let rec_b = daemon_a
            .list_paired_devices_with_status()
            .into_iter()
            .find(|p| p.record.device_id == daemon_b.device_id())
            .unwrap();
        assert_eq!(rec_b.record.custom_alias.as_deref(), Some("My Pixel"));
        assert_eq!(rec_b.record.display_name, "Phone-B");
        assert!(rec_b.last_dial_error.is_none());

        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[tokio::test]
    async fn clipboard_master_switch_blocks_startup_and_hot_reload_without_breaking_peers() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        #[derive(Default)]
        struct CountSink(AtomicUsize);
        #[async_trait::async_trait]
        impl prismlink_plugin_core::OsClipboardApplier for CountSink {
            async fn apply_text(&self, _: &str) -> Result<(), String> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
            async fn apply_image_png(&self, _: &[u8]) -> Result<(), String> {
                self.0.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }

        let dir_s = temp_dir("clip-master-s");
        let dir_r = temp_dir("clip-master-r");
        let cfg_r = dir_r.join("daemon.toml");
        let sink = Arc::new(CountSink::default());

        let mut opts_s = PeerDaemonOptions::for_data_dir(dir_s.clone(), "Sender");
        opts_s.bind_addr = "127.0.0.1:0".parse().unwrap();
        opts_s.clipboard_enabled = true;

        let mut opts_r = PeerDaemonOptions::for_data_dir(dir_r.clone(), "Receiver");
        opts_r.bind_addr = "127.0.0.1:0".parse().unwrap();
        opts_r.config_path = Some(cfg_r.clone());
        opts_r.clipboard_enabled = false;
        opts_r.clipboard_applier = Some(sink.clone());

        let sender = PeerDaemon::start(opts_s).await.unwrap();
        let receiver = PeerDaemon::start(opts_r).await.unwrap();

        let pin = receiver.issue_pairing_pin();
        sender
            .connect_to_peer(
                receiver.listen_addr(),
                Some(receiver.device_id()),
                Some(pin),
                false,
            )
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;

        // 1. Startup disabled: 0 history items, 0 OS writes, local broadcast on disabled receiver fails.
        sender
            .clipboard()
            .broadcast_local_text(
                sender.plugin_bus().context(),
                "blocked-at-startup",
                &Default::default(),
            )
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(receiver.clipboard().history_snapshot().len(), 0);
        assert_eq!(sink.0.load(Ordering::SeqCst), 0);
        assert!(
            receiver
                .clipboard()
                .broadcast_local_text(
                    receiver.plugin_bus().context(),
                    "local-denied",
                    &Default::default()
                )
                .await
                .is_err()
        );

        // 2. Hot-enable in-app-only: history records 1 item, OS writes remain 0.
        let mut cfg = DaemonConfig {
            clipboard_enabled: true,
            clipboard_in_app_only: true,
            ..DaemonConfig::default()
        };
        cfg.save_to_path(&cfg_r).unwrap();
        receiver.reload_config().unwrap();
        sender
            .clipboard()
            .broadcast_local_text(
                sender.plugin_bus().context(),
                "in-app-only-msg",
                &Default::default(),
            )
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(receiver.clipboard().history_snapshot().len(), 1);
        assert_eq!(sink.0.load(Ordering::SeqCst), 0);

        // 3. Hot-enable full OS apply: history becomes 2, OS writes becomes 1.
        cfg.clipboard_in_app_only = false;
        cfg.save_to_path(&cfg_r).unwrap();
        receiver.reload_config().unwrap();
        sender
            .clipboard()
            .broadcast_local_text(
                sender.plugin_bus().context(),
                "full-apply-msg",
                &Default::default(),
            )
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(receiver.clipboard().history_snapshot().len(), 2);
        assert_eq!(sink.0.load(Ordering::SeqCst), 1);

        // 4. Hot-disable again: no new history or OS write, and peer connection stays alive!
        cfg.clipboard_enabled = false;
        cfg.save_to_path(&cfg_r).unwrap();
        receiver.reload_config().unwrap();
        sender
            .clipboard()
            .broadcast_local_text(
                sender.plugin_bus().context(),
                "blocked-after-hot-off",
                &Default::default(),
            )
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(receiver.clipboard().history_snapshot().len(), 2);
        assert_eq!(sink.0.load(Ordering::SeqCst), 1);
        assert_eq!(receiver.connections().connected_count(), 1);

        let _ = std::fs::remove_dir_all(&dir_s);
        let _ = std::fs::remove_dir_all(&dir_r);
    }

    #[tokio::test]
    async fn paused_media_player_pushes_immediately_on_connect_without_29s_wait() {
        struct PausedPlayer;
        #[async_trait::async_trait]
        impl prismlink_plugin_core::MediaPlatformBridge for PausedPlayer {
            async fn players(
                &self,
            ) -> Result<Vec<prismlink_protocol::proto::MediaStateMsg>, String> {
                Ok(vec![prismlink_protocol::proto::MediaStateMsg {
                    player_id: "spotify".into(),
                    track_id: "t1".into(),
                    title: "Paused Track".into(),
                    playback_state:
                        prismlink_protocol::proto::MediaPlaybackStateProto::MediaPlaybackPaused
                            as i32,
                    can_play_pause: true,
                    ..Default::default()
                }])
            }
            async fn execute_targeted(
                &self,
                _: &str,
                _: prismlink_plugin_core::MediaControlAction,
            ) -> Result<(), String> {
                Ok(())
            }
        }

        let dir_a = temp_dir("media-fast-a");
        let dir_b = temp_dir("media-fast-b");
        let mut opts_a = PeerDaemonOptions::for_data_dir(dir_a.clone(), "A");
        opts_a.bind_addr = "127.0.0.1:0".parse().unwrap();
        opts_a.media_bridge = Some(Arc::new(PausedPlayer));
        let mut opts_b = PeerDaemonOptions::for_data_dir(dir_b.clone(), "B");
        opts_b.bind_addr = "127.0.0.1:0".parse().unwrap();
        opts_b.media_bridge = Some(Arc::new(PausedPlayer));

        let a = PeerDaemon::start(opts_a).await.unwrap();
        let b = PeerDaemon::start(opts_b).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;

        let pin = b.issue_pairing_pin();
        a.connect_to_peer(b.listen_addr(), Some(b.device_id()), Some(pin), false)
            .await
            .unwrap();

        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while a
            .media()
            .visible_peer_states(a.plugin_bus().context())
            .is_empty()
        {
            assert!(
                tokio::time::Instant::now() < deadline,
                "paused media snapshot must arrive within 2s of peer connect"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    #[tokio::test]
    async fn wrong_pin_and_corrupt_config_errors_preserve_contract() {
        let dir_a = temp_dir("err-contract-a");
        let dir_b = temp_dir("err-contract-b");
        let cfg_a = dir_a.join("daemon.toml");

        let mut opts_a = PeerDaemonOptions::for_data_dir(dir_a.clone(), "KeepMe");
        opts_a.bind_addr = "127.0.0.1:0".parse().unwrap();
        opts_a.config_path = Some(cfg_a.clone());
        let mut opts_b = PeerDaemonOptions::for_data_dir(dir_b.clone(), "Client");
        opts_b.bind_addr = "127.0.0.1:0".parse().unwrap();

        let a = PeerDaemon::start(opts_a).await.unwrap();
        let b = PeerDaemon::start(opts_b).await.unwrap();

        // A04: Wrong PIN must report [ERR_PAKE_PIN_INVALID] and never contain "mismatch".
        let pin = a.issue_pairing_pin();
        let wrong = if pin == "000000" { "111111" } else { "000000" };
        let err = b
            .connect_to_peer(a.listen_addr(), None, Some(wrong.into()), false)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("[ERR_PAKE_PIN_INVALID]"),
            "unexpected err: {err}"
        );
        assert!(
            !err.to_ascii_lowercase().contains("mismatch"),
            "wrong PIN error must not trigger identity mismatch matchers: {err}"
        );
        assert_eq!(a.connections().connected_count(), 0);

        // A08: Corrupt daemon.toml must NEVER be overwritten with defaults on rename.
        std::fs::write(&cfg_a, "this is = [not valid toml").unwrap();
        assert!(a.set_local_device_name("ShouldFail".into()).is_err());
        assert_eq!(a.status_snapshot().device_name, "KeepMe");
        assert_eq!(
            std::fs::read_to_string(&cfg_a).unwrap(),
            "this is = [not valid toml"
        );

        // A10: Path traversal in staged clipboard payload must be rejected.
        assert!(read_and_unlink_staged_clipboard_payload("/etc/passwd").is_err());

        // P1 #3: `push_text` with `apply_to_os = true` must record history AND apply to OS without
        // self-suppressing via remote anti-loop lock.
        struct CountSink(Arc<std::sync::atomic::AtomicUsize>);
        #[async_trait::async_trait]
        impl prismlink_plugin_core::OsClipboardApplier for CountSink {
            async fn apply_text(&self, _text: &str) -> Result<(), String> {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }
            async fn apply_image_png(&self, _png: &[u8]) -> Result<(), String> {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }
        }
        let dir_c = std::env::temp_dir().join(format!("pl-push-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir_c).unwrap();
        let sink = Arc::new(CountSink(Arc::new(std::sync::atomic::AtomicUsize::new(0))));
        let mut opts_c = PeerDaemonOptions::for_data_dir(dir_c.clone(), "PushNode");
        opts_c.bind_addr = "127.0.0.1:0".parse().unwrap();
        opts_c.clipboard_applier = Some(sink.clone());
        let c = PeerDaemon::start(opts_c).await.unwrap();
        let resp = DaemonIpcHandler::handle(
            c.as_ref(),
            DaemonIpcRequest::PluginAction {
                plugin_id: PLUGIN_ID_CLIPBOARD.into(),
                action: "push_text".into(),
                params: serde_json::json!({ "text": "hello-cli-push", "apply_to_os": true }),
            },
        )
        .await;
        match resp {
            DaemonIpcResponse::Ok { data } => {
                assert_eq!(data["applied"], serde_json::json!(true));
                assert!(
                    !data["status"].as_str().unwrap_or("").contains("Suppressed"),
                    "push_text must not self-suppress: {data}"
                );
            }
            other => panic!("unexpected push_text response: {other:?}"),
        }
        assert_eq!(c.clipboard().history_snapshot().len(), 1);
        assert_eq!(sink.0.load(std::sync::atomic::Ordering::SeqCst), 1);

        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
        let _ = std::fs::remove_dir_all(&dir_c);
    }
}

#[cfg(test)]
mod consent_tests;
