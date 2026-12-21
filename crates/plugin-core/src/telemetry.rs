//! P0 Plugin 1 (`core.telemetry`): low-frequency device telemetry (online, battery,
//! charging, network type, remote-host readiness / Android tier) and "Ring to Find Device".

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use prismlink_protocol::DeviceId;
use prismlink_protocol::proto::{
    AndroidHostTierProto, NetworkTypeProto, PluginEnvelope, RingDeviceAckMsg, RingDeviceRequestMsg,
    TelemetryStatusMsg,
};
use prost::Message;
use serde::{Deserialize, Serialize};

use crate::{
    ConnectedPeerInfo, PeerPlugin, PerPeerAcl, PluginContext, PluginError, PluginUiEvent,
    now_unix_ms,
};

pub const PLUGIN_ID_TELEMETRY: &str = "core.telemetry";
pub const MSG_TELEMETRY_STATUS: u32 = 1;
pub const MSG_RING_DEVICE_REQUEST: u32 = 2;
pub const MSG_RING_DEVICE_ACK: u32 = 3;

/// Throttling window for periodic telemetry pushes when values haven't changed.
pub const TELEMETRY_PUSH_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DeviceNetworkType {
    #[default]
    Unknown,
    Ethernet,
    Wifi,
    Cellular,
    Tailscale,
    Relay,
}

impl From<DeviceNetworkType> for NetworkTypeProto {
    fn from(v: DeviceNetworkType) -> Self {
        match v {
            DeviceNetworkType::Unknown => Self::NetworkTypeUnknown,
            DeviceNetworkType::Ethernet => Self::NetworkTypeEthernet,
            DeviceNetworkType::Wifi => Self::NetworkTypeWifi,
            DeviceNetworkType::Cellular => Self::NetworkTypeCellular,
            DeviceNetworkType::Tailscale => Self::NetworkTypeTailscale,
            DeviceNetworkType::Relay => Self::NetworkTypeRelay,
        }
    }
}

impl From<NetworkTypeProto> for DeviceNetworkType {
    fn from(v: NetworkTypeProto) -> Self {
        match v {
            NetworkTypeProto::NetworkTypeEthernet => Self::Ethernet,
            NetworkTypeProto::NetworkTypeWifi => Self::Wifi,
            NetworkTypeProto::NetworkTypeCellular => Self::Cellular,
            NetworkTypeProto::NetworkTypeTailscale => Self::Tailscale,
            NetworkTypeProto::NetworkTypeRelay => Self::Relay,
            NetworkTypeProto::NetworkTypeUnknown => Self::Unknown,
        }
    }
}

impl DeviceNetworkType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Ethernet => "ethernet",
            Self::Wifi => "wifi",
            Self::Cellular => "cellular",
            Self::Tailscale => "tailscale",
            Self::Relay => "relay",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AndroidHostTier {
    #[default]
    None,
    ShellAdb,
    Shizuku,
    Root,
}

impl From<AndroidHostTier> for AndroidHostTierProto {
    fn from(v: AndroidHostTier) -> Self {
        match v {
            AndroidHostTier::None => Self::AndroidHostTierNone,
            AndroidHostTier::ShellAdb => Self::AndroidHostTierShellAdb,
            AndroidHostTier::Shizuku => Self::AndroidHostTierShizuku,
            AndroidHostTier::Root => Self::AndroidHostTierRoot,
        }
    }
}

impl From<AndroidHostTierProto> for AndroidHostTier {
    fn from(v: AndroidHostTierProto) -> Self {
        match v {
            AndroidHostTierProto::AndroidHostTierShellAdb => Self::ShellAdb,
            AndroidHostTierProto::AndroidHostTierShizuku => Self::Shizuku,
            AndroidHostTierProto::AndroidHostTierRoot => Self::Root,
            AndroidHostTierProto::AndroidHostTierNone => Self::None,
        }
    }
}

impl AndroidHostTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::ShellAdb => "shell_adb",
            Self::Shizuku => "shizuku",
            Self::Root => "root",
        }
    }
}

/// Snapshot of a device's live health & availability telemetry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceTelemetrySnapshot {
    pub online: bool,
    /// `0..=100` for battery-powered devices; `255` for desktop AC / unknown.
    pub battery_percent: u8,
    pub is_charging: bool,
    pub network_type: DeviceNetworkType,
    pub remote_host_ready: bool,
    pub android_host_tier: AndroidHostTier,
    pub screen_locked: bool,
    pub timestamp_ms: u64,
}

impl Default for DeviceTelemetrySnapshot {
    fn default() -> Self {
        Self {
            online: true,
            battery_percent: 255,
            is_charging: false,
            network_type: DeviceNetworkType::Unknown,
            remote_host_ready: false,
            android_host_tier: AndroidHostTier::None,
            screen_locked: false,
            timestamp_ms: now_unix_ms(),
        }
    }
}

impl DeviceTelemetrySnapshot {
    pub fn to_proto(&self) -> TelemetryStatusMsg {
        TelemetryStatusMsg {
            online: self.online,
            battery_percent: u32::from(self.battery_percent),
            is_charging: self.is_charging,
            network_type: NetworkTypeProto::from(self.network_type) as i32,
            remote_host_ready: self.remote_host_ready,
            android_host_tier: AndroidHostTierProto::from(self.android_host_tier) as i32,
            timestamp_ms: self.timestamp_ms,
            screen_locked: self.screen_locked,
        }
    }

    pub fn from_proto(msg: &TelemetryStatusMsg) -> Self {
        let net = NetworkTypeProto::try_from(msg.network_type)
            .unwrap_or(NetworkTypeProto::NetworkTypeUnknown);
        let tier = AndroidHostTierProto::try_from(msg.android_host_tier)
            .unwrap_or(AndroidHostTierProto::AndroidHostTierNone);
        Self {
            online: msg.online,
            battery_percent: msg.battery_percent.min(255) as u8,
            is_charging: msg.is_charging,
            network_type: DeviceNetworkType::from(net),
            remote_host_ready: msg.remote_host_ready,
            android_host_tier: AndroidHostTier::from(tier),
            screen_locked: msg.screen_locked,
            timestamp_ms: msg.timestamp_ms,
        }
    }

    fn semantically_equal(&self, other: &Self) -> bool {
        self.online == other.online
            && self.battery_percent == other.battery_percent
            && self.is_charging == other.is_charging
            && self.network_type == other.network_type
            && self.remote_host_ready == other.remote_host_ready
            && self.android_host_tier == other.android_host_tier
            && self.screen_locked == other.screen_locked
    }
}

/// Platform hook invoked when a trusted peer triggers "Ring to Find Device".
#[async_trait]
pub trait RingDeviceHandler: Send + Sync {
    async fn handle_ring(
        &self,
        from_peer: DeviceId,
        duration_secs: u32,
        pattern: &str,
        stop: bool,
    ) -> Result<String, String>;
}

/// Default no-op / logging handler when no OS audio ringer is attached (e.g. headless tests).
pub struct NoopRingHandler;

#[async_trait]
impl RingDeviceHandler for NoopRingHandler {
    async fn handle_ring(
        &self,
        _from_peer: DeviceId,
        duration_secs: u32,
        pattern: &str,
        stop: bool,
    ) -> Result<String, String> {
        if stop {
            Ok("ring stopped".into())
        } else {
            Ok(format!("ringing for {duration_secs}s ({pattern})"))
        }
    }
}

pub struct TelemetryPlugin {
    local_snapshot: RwLock<DeviceTelemetrySnapshot>,
    last_pushed: Mutex<Option<(DeviceTelemetrySnapshot, Instant)>>,
    peer_snapshots: RwLock<HashMap<DeviceId, DeviceTelemetrySnapshot>>,
    ring_handler: Arc<dyn RingDeviceHandler>,
}

impl TelemetryPlugin {
    pub fn new(
        initial_local: DeviceTelemetrySnapshot,
        ring_handler: Arc<dyn RingDeviceHandler>,
    ) -> Self {
        Self {
            local_snapshot: RwLock::new(initial_local),
            last_pushed: Mutex::new(None),
            peer_snapshots: RwLock::new(HashMap::new()),
            ring_handler,
        }
    }

    pub fn local_snapshot(&self) -> DeviceTelemetrySnapshot {
        self.local_snapshot.read().unwrap().clone()
    }

    pub fn peer_snapshot(&self, peer_id: &DeviceId) -> Option<DeviceTelemetrySnapshot> {
        self.peer_snapshots.read().unwrap().get(peer_id).cloned()
    }

    pub fn all_peer_snapshots(&self) -> HashMap<DeviceId, DeviceTelemetrySnapshot> {
        self.peer_snapshots.read().unwrap().clone()
    }

    /// Update local telemetry and broadcast to connected peers if state changed or 60s elapsed.
    pub async fn update_local_and_broadcast(
        &self,
        ctx: &PluginContext,
        mut snapshot: DeviceTelemetrySnapshot,
        force: bool,
    ) -> usize {
        snapshot.timestamp_ms = now_unix_ms();
        *self.local_snapshot.write().unwrap() = snapshot.clone();

        let should_push = {
            let mut last = self.last_pushed.lock().unwrap();
            let now = Instant::now();
            let push = match &*last {
                None => true,
                Some((prev, ts)) => {
                    force
                        || !prev.semantically_equal(&snapshot)
                        || now.duration_since(*ts) >= TELEMETRY_PUSH_INTERVAL
                }
            };
            if push {
                *last = Some((snapshot.clone(), now));
            }
            push
        };
        if !should_push {
            return 0;
        }

        let msg = snapshot.to_proto();
        let mut sent = 0usize;
        for peer in ctx.list_connected_peers() {
            if ctx
                .peer_acl(&peer.device_id)
                .is_some_and(|acl| self.is_allowed(&acl))
                && ctx
                    .send_message(
                        peer.device_id,
                        PLUGIN_ID_TELEMETRY,
                        MSG_TELEMETRY_STATUS,
                        0,
                        &msg,
                    )
                    .await
                    .is_ok()
            {
                sent += 1;
            }
        }
        sent
    }

    /// Send a "Ring to Find Device" command to a connected peer.
    pub async fn ring_peer(
        &self,
        ctx: &PluginContext,
        peer_id: DeviceId,
        duration_secs: u32,
        pattern: impl Into<String>,
        stop: bool,
    ) -> Result<u64, PluginError> {
        let req = RingDeviceRequestMsg {
            duration_secs: duration_secs.clamp(1, 60),
            pattern: pattern.into(),
            stop,
        };
        ctx.send_message(
            peer_id,
            PLUGIN_ID_TELEMETRY,
            MSG_RING_DEVICE_REQUEST,
            0,
            &req,
        )
        .await
    }
}

#[async_trait]
impl PeerPlugin for TelemetryPlugin {
    fn id(&self) -> &'static str {
        PLUGIN_ID_TELEMETRY
    }

    fn is_allowed(&self, acl: &PerPeerAcl) -> bool {
        acl.allow_telemetry
    }

    async fn on_peer_connected(&self, ctx: &PluginContext, peer: &ConnectedPeerInfo) {
        let msg = self.local_snapshot().to_proto();
        let _ = ctx
            .send_message(
                peer.device_id,
                PLUGIN_ID_TELEMETRY,
                MSG_TELEMETRY_STATUS,
                0,
                &msg,
            )
            .await;
    }

    async fn on_peer_disconnected(&self, _ctx: &PluginContext, peer_id: DeviceId) {
        if let Some(entry) = self.peer_snapshots.write().unwrap().get_mut(&peer_id) {
            entry.online = false;
        }
    }

    async fn on_message(
        &self,
        ctx: &PluginContext,
        peer_id: DeviceId,
        env: PluginEnvelope,
    ) -> Result<(), PluginError> {
        match env.msg_type {
            MSG_TELEMETRY_STATUS => {
                let msg = TelemetryStatusMsg::decode(env.payload.as_ref())
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                let snap = DeviceTelemetrySnapshot::from_proto(&msg);
                self.peer_snapshots
                    .write()
                    .unwrap()
                    .insert(peer_id, snap.clone());
                ctx.emit_ui_event(PluginUiEvent::TelemetryUpdated {
                    device_id: peer_id.to_string(),
                    battery_percent: snap.battery_percent,
                    is_charging: snap.is_charging,
                    network_type: snap.network_type.as_str().to_owned(),
                    remote_host_ready: snap.remote_host_ready,
                    android_host_tier: snap.android_host_tier.as_str().to_owned(),
                    screen_locked: snap.screen_locked,
                });
                Ok(())
            }
            MSG_RING_DEVICE_REQUEST => {
                let req = RingDeviceRequestMsg::decode(env.payload.as_ref())
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                let duration = req.duration_secs.clamp(1, 60);
                let pattern = if req.pattern.is_empty() {
                    "default".to_owned()
                } else {
                    req.pattern.chars().take(32).collect()
                };
                ctx.emit_ui_event(PluginUiEvent::RingRequested {
                    from_device_id: peer_id.to_string(),
                    duration_secs: duration,
                    pattern: pattern.clone(),
                    stop: req.stop,
                });
                let ack = match self
                    .ring_handler
                    .handle_ring(peer_id, duration, &pattern, req.stop)
                    .await
                {
                    Ok(detail) => RingDeviceAckMsg {
                        accepted: true,
                        silenced_by_user: req.stop,
                        detail,
                    },
                    Err(detail) => RingDeviceAckMsg {
                        accepted: false,
                        silenced_by_user: false,
                        detail,
                    },
                };
                let _ = ctx
                    .send_message(
                        peer_id,
                        PLUGIN_ID_TELEMETRY,
                        MSG_RING_DEVICE_ACK,
                        env.msg_seq,
                        &ack,
                    )
                    .await;
                Ok(())
            }
            MSG_RING_DEVICE_ACK => {
                let _ack = RingDeviceAckMsg::decode(env.payload.as_ref())
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                Ok(())
            }
            other => Err(PluginError::InvalidPayload(format!(
                "unknown core.telemetry msg_type {other}"
            ))),
        }
    }
}
