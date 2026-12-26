//! Bidirectional media sessions. A device can expose several playback sessions.
//! The network reader dispatches each plugin message in a bounded, independent
//! task. Confirming one command must never require another media command to run.
use crate::{ConnectedPeerInfo, PeerPlugin, PerPeerAcl, PluginContext, PluginError, PluginUiEvent};
use async_trait::async_trait;
use prismlink_protocol::DeviceId;
use prismlink_protocol::proto::{
    MediaControlActionProto as Wire, MediaControlMsg, MediaControlResultMsg,
    MediaPlaybackStateProto as Playback, MediaPlayersMsg, MediaStateMsg, PluginEnvelope,
};
use prost::Message;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use tokio::time::{sleep, timeout};

pub const PLUGIN_ID_MEDIA: &str = "core.media";
pub const MSG_MEDIA_STATE: u32 = 1;
// v1 command 2 had no target and old decoders would ignore the player ID.
pub const MSG_MEDIA_CONTROL: u32 = 5;
pub const MSG_MEDIA_PLAYERS: u32 = 3;
pub const MSG_MEDIA_RESULT: u32 = 4;
const MAX_PLAYERS: usize = 16;
const MAX_COVER: usize = 32 * 1024;
const MAX_PENDING: usize = 32;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(6);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaControlAction {
    PlayPause,
    Next,
    Previous,
    Seek(u64),
    SetVolume(u32),
    ToggleMute,
    Play,
    Pause,
    Mute,
    Unmute,
}

impl MediaControlAction {
    fn decode(msg: &MediaControlMsg) -> Result<Self, &'static str> {
        Ok(match msg.action() {
            Wire::MediaControlActionPlayPause => Self::PlayPause,
            Wire::MediaControlActionPlay => Self::Play,
            Wire::MediaControlActionPause => Self::Pause,
            Wire::MediaControlActionNext => Self::Next,
            Wire::MediaControlActionPrevious => Self::Previous,
            Wire::MediaControlActionSeek => Self::Seek(msg.seek_position_ms),
            Wire::MediaControlActionSetVolume if msg.volume_pct <= 100 => {
                Self::SetVolume(msg.volume_pct)
            }
            Wire::MediaControlActionToggleMute => Self::ToggleMute,
            Wire::MediaControlActionMute => Self::Mute,
            Wire::MediaControlActionUnmute => Self::Unmute,
            _ => return Err("unsupported"),
        })
    }

    fn encode(self) -> Wire {
        match self {
            Self::PlayPause => Wire::MediaControlActionPlayPause,
            Self::Play => Wire::MediaControlActionPlay,
            Self::Pause => Wire::MediaControlActionPause,
            Self::Next => Wire::MediaControlActionNext,
            Self::Previous => Wire::MediaControlActionPrevious,
            Self::Seek(_) => Wire::MediaControlActionSeek,
            Self::SetVolume(_) => Wire::MediaControlActionSetVolume,
            Self::ToggleMute => Wire::MediaControlActionToggleMute,
            Self::Mute => Wire::MediaControlActionMute,
            Self::Unmute => Wire::MediaControlActionUnmute,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Play | Self::Pause | Self::PlayPause => "play",
            Self::Next => "next",
            Self::Previous => "previous",
            Self::Seek(_) => "seek",
            Self::SetVolume(_) => "volume",
            Self::Mute | Self::Unmute | Self::ToggleMute => "mute",
        }
    }

    fn supported(self, state: &MediaStateMsg) -> bool {
        match self {
            Self::PlayPause | Self::Play | Self::Pause => state.can_play_pause,
            Self::Next => state.can_next,
            Self::Previous => state.can_previous,
            Self::Seek(position) => {
                state.can_seek && state.duration_ms > 0 && position <= state.duration_ms
            }
            Self::SetVolume(volume) => state.can_volume && volume <= 100,
            Self::ToggleMute | Self::Mute | Self::Unmute => state.can_mute,
        }
    }

    fn confirmed(self, old: &MediaStateMsg, new: &MediaStateMsg) -> bool {
        match self {
            Self::Play => new.playback_state() == Playback::MediaPlaybackPlaying,
            Self::Pause => new.playback_state() == Playback::MediaPlaybackPaused,
            Self::PlayPause => old.playback_state != new.playback_state,
            Self::Next | Self::Previous => {
                old.track_id != new.track_id || old.title != new.title || old.artist != new.artist
            }
            Self::Seek(t) => new.track_id == old.track_id && new.position_ms.abs_diff(t) <= 1500,
            Self::SetVolume(v) => {
                // A platform with 15 intervals maps 50% to step 8 (53%).
                // Confirm its realizable volume rather than accepting a broad
                // tolerance that could mask a command that never ran.
                let steps = u64::from(new.volume_steps);
                let expected = if steps == 0 {
                    v
                } else {
                    let step = (u64::from(v) * steps + 50) / 100;
                    ((step * 100 + steps / 2) / steps) as u32
                };
                expected.abs_diff(new.volume_pct) <= 1
            }
            Self::ToggleMute => new.muted != old.muted,
            Self::Mute => new.muted,
            Self::Unmute => !new.muted,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerMediaState {
    pub device_id: String,
    pub player_id: String,
    pub track_id: String,
    pub player_name: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub playback_state: String,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub volume_pct: u32,
    pub muted: bool,
    pub can_play_pause: bool,
    pub can_next: bool,
    pub can_previous: bool,
    pub can_seek: bool,
    pub can_volume: bool,
    pub can_mute: bool,
    #[serde(with = "prismlink_media_common::serde_bytes_b64", default)]
    pub cover_thumbnail: Vec<u8>,
    pub cover_mime: String,
    pub error_code: String,
}

impl PeerMediaState {
    fn from_msg(peer: DeviceId, msg: MediaStateMsg) -> Self {
        let playback_state = match msg.playback_state() {
            Playback::MediaPlaybackPlaying => "playing",
            Playback::MediaPlaybackPaused => "paused",
            Playback::MediaPlaybackStopped => "stopped",
        }
        .to_owned();
        let mut state = Self {
            device_id: peer.to_string(),
            player_id: msg.player_id,
            track_id: msg.track_id,
            player_name: msg.player_name,
            title: msg.title,
            artist: msg.artist,
            album: msg.album,
            playback_state,
            position_ms: msg.position_ms,
            duration_ms: msg.duration_ms,
            volume_pct: msg.volume_pct.min(100),
            muted: msg.muted,
            can_play_pause: msg.can_play_pause,
            can_next: msg.can_next,
            can_previous: msg.can_previous,
            can_seek: msg.can_seek,
            can_volume: msg.can_volume,
            can_mute: msg.can_mute,
            ..Self::default()
        };
        if !msg.cover_thumbnail.is_empty()
            && msg.cover_thumbnail.len() <= MAX_COVER
            && matches!(
                msg.cover_mime.as_str(),
                "image/png" | "image/jpeg" | "image/webp"
            )
            && blake3::hash(&msg.cover_thumbnail).as_bytes() == msg.cover_hash.as_ref()
        {
            state.cover_thumbnail = msg.cover_thumbnail.to_vec();
            state.cover_mime = msg.cover_mime;
        }
        state
    }
}

#[async_trait]
pub trait MediaPlatformBridge: Send + Sync {
    async fn players(&self) -> Result<Vec<MediaStateMsg>, String> {
        Err("unsupported".into())
    }
    async fn execute_targeted(
        &self,
        _player_id: &str,
        _action: MediaControlAction,
    ) -> Result<(), String> {
        Err("unsupported".into())
    }
}

pub struct NoopMediaBridge;
#[async_trait]
impl MediaPlatformBridge for NoopMediaBridge {}

fn code(reason: &str) -> &'static str {
    match reason {
        "unsupported" => "unsupported",
        "player_unavailable" => "player_unavailable",
        "permission_denied" => "permission_denied",
        "timeout" => "timeout",
        "busy" => "busy",
        "offline" => "offline",
        _ => "execution_failed",
    }
}

fn allowed(ctx: &PluginContext, peer: DeviceId, direction: &str, action: &str) -> bool {
    ctx.peer_acl(&peer)
        .is_some_and(|acl| acl.permits(&format!("media.{direction}.{action}")))
}

struct Snapshot {
    conn_id: u64,
    seq: u64,
    received: Instant,
    states: Vec<PeerMediaState>,
}

struct Pending {
    player: String,
    tx: oneshot::Sender<Result<(), String>>,
}
type PendingMap = Mutex<HashMap<(DeviceId, u64), Pending>>;
struct PendingGuard<'a>(&'a PendingMap, DeviceId, u64);
impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().remove(&(self.1, self.2));
    }
}

pub struct MediaControlPlugin {
    snapshots: RwLock<HashMap<DeviceId, Snapshot>>,
    pending: PendingMap,
    bridge: Arc<dyn MediaPlatformBridge>,
    // Avoid overlapping polls racing a command or another poll.
    sampling: tokio::sync::Mutex<()>,
    commands: tokio::sync::Mutex<()>,
    sent: Mutex<HashMap<DeviceId, (u64, blake3::Hash, Instant)>>,
}

impl MediaControlPlugin {
    pub fn new(bridge: Arc<dyn MediaPlatformBridge>) -> Self {
        Self {
            snapshots: RwLock::default(),
            pending: Mutex::default(),
            bridge,
            sampling: tokio::sync::Mutex::new(()),
            commands: tokio::sync::Mutex::new(()),
            sent: Mutex::default(),
        }
    }
    pub fn peer_state(&self, peer: &DeviceId) -> Option<PeerMediaState> {
        self.snapshots
            .read()
            .unwrap()
            .get(peer)?
            .states
            .first()
            .cloned()
    }
    pub fn all_peer_states(&self) -> Vec<PeerMediaState> {
        self.collect_states(|_| true)
    }
    pub fn enforce_policy(&self, peer: DeviceId, acl: &PerPeerAcl) {
        if !acl.permits("media.receive.state") {
            self.snapshots.write().unwrap().remove(&peer);
        }
    }
    pub fn visible_peer_states(&self, ctx: &PluginContext) -> Vec<PeerMediaState> {
        self.collect_states(|peer| {
            ctx.connected_peer(peer).is_some() && allowed(ctx, *peer, "receive", "state")
        })
    }
    fn collect_states(&self, visible: impl Fn(&DeviceId) -> bool) -> Vec<PeerMediaState> {
        let mut rows: Vec<_> = self
            .snapshots
            .read()
            .unwrap()
            .iter()
            .filter(|(p, s)| visible(p) && s.received.elapsed() < Duration::from_secs(90))
            .flat_map(|(_, s)| s.states.iter().cloned())
            .collect();
        rows.sort_by(|a, b| (&a.device_id, &a.player_id).cmp(&(&b.device_id, &b.player_id)));
        // Decimal byte arrays in local JSON IPC can expand to 4x the binary size.
        let mut budget = 32 * 1024;
        for row in &mut rows {
            if row.cover_thumbnail.len() > budget {
                row.cover_thumbnail.clear();
                row.cover_mime.clear();
            }
            budget -= row.cover_thumbnail.len();
        }
        rows
    }
    pub fn cached_cover(&self, hash: &[u8]) -> Option<Vec<u8>> {
        self.lookup_cover(None, hash)
    }
    pub fn cached_cover_for_peer(&self, peer: DeviceId, hash: &[u8]) -> Option<Vec<u8>> {
        self.lookup_cover(Some(peer), hash)
    }
    fn lookup_cover(&self, peer: Option<DeviceId>, hash: &[u8]) -> Option<Vec<u8>> {
        self.snapshots
            .read()
            .unwrap()
            .iter()
            .filter(|(p, _)| peer.is_none_or(|v| v == **p))
            .flat_map(|(_, s)| s.states.iter())
            .map(|s| &s.cover_thumbnail)
            .find(|v| !v.is_empty() && blake3::hash(v).as_bytes() == hash)
            .cloned()
    }

    pub async fn refresh_local_states(&self, ctx: &PluginContext) -> usize {
        let mut enabled = false;
        for peer in ctx.list_connected_peers() {
            if allowed(ctx, peer.device_id, "send", "state") {
                enabled = true;
            } else {
                let previous = self.sent.lock().unwrap().remove(&peer.device_id);
                // Clear a previously shared list without querying the player,
                // forwarding any metadata or disturbing the current playback.
                if previous.is_some_and(|(generation, _, _)| generation == peer.conn_id) {
                    let empty = MediaPlayersMsg {
                        players: vec![],
                        unavailable: "permission_denied".into(),
                    };
                    let _ = ctx
                        .send_control_notice(
                            peer.device_id,
                            PLUGIN_ID_MEDIA,
                            MSG_MEDIA_PLAYERS,
                            0,
                            &empty,
                        )
                        .await;
                }
            }
        }
        if !enabled {
            return 0;
        }
        let _guard = self.sampling.lock().await;
        let (players, reason) = match timeout(Duration::from_secs(3), self.bridge.players()).await {
            Ok(Ok(players)) => (players, ""),
            Ok(Err(e)) => (Vec::new(), code(&e)),
            Err(_) => (Vec::new(), "timeout"),
        };
        self.publish(ctx, players, reason).await
    }

    pub async fn broadcast_local_state(&self, ctx: &PluginContext, msg: &MediaStateMsg) -> usize {
        self.publish(ctx, vec![msg.clone()], "").await
    }

    async fn publish(
        &self,
        ctx: &PluginContext,
        players: Vec<MediaStateMsg>,
        reason: &str,
    ) -> usize {
        let mut sent = 0;
        for peer in ctx.list_connected_peers() {
            if !allowed(ctx, peer.device_id, "send", "state") {
                continue;
            }
            let mut msg = MediaPlayersMsg {
                players: vec![],
                unavailable: reason.to_owned(),
            };
            let mut cover_budget = 64 * 1024;
            for mut p in players
                .iter()
                .filter(|p| !p.player_id.is_empty())
                .take(MAX_PLAYERS)
                .cloned()
            {
                if p.cover_thumbnail.len() > MAX_COVER || p.cover_thumbnail.len() > cover_budget {
                    p.cover_thumbnail.clear();
                    p.cover_mime.clear();
                }
                cover_budget -= p.cover_thumbnail.len();
                p.cover_hash = if p.cover_thumbnail.is_empty() {
                    Default::default()
                } else {
                    blake3::hash(&p.cover_thumbnail).as_bytes().to_vec().into()
                };
                for field in [
                    &mut p.player_name,
                    &mut p.title,
                    &mut p.artist,
                    &mut p.album,
                ] {
                    *field = field.chars().take(256).collect();
                }
                if p.player_id.len() > 512 || p.track_id.len() > 1024 {
                    continue;
                }
                let acl = ctx.peer_acl(&peer.device_id);
                let permits = |action: &str| {
                    acl.as_ref()
                        .is_some_and(|a| a.permits(&format!("media.receive.{action}")))
                };
                p.can_play_pause &= permits("play");
                p.can_next &= permits("next");
                p.can_previous &= permits("previous");
                p.can_seek &= permits("seek");
                p.can_volume &= permits("volume");
                p.can_mute &= permits("mute");
                msg.players.push(p);
            }
            let digest = blake3::hash(&msg.encode_to_vec());
            if self.sent.lock().unwrap().get(&peer.device_id).is_some_and(
                |(generation, hash, t)| {
                    *generation == peer.conn_id
                        && *hash == digest
                        && t.elapsed() < Duration::from_secs(10)
                },
            ) {
                continue;
            }
            if allowed(ctx, peer.device_id, "send", "state")
                && ctx
                    .send_message(peer.device_id, PLUGIN_ID_MEDIA, MSG_MEDIA_PLAYERS, 0, &msg)
                    .await
                    .is_ok()
            {
                self.sent
                    .lock()
                    .unwrap()
                    .insert(peer.device_id, (peer.conn_id, digest, Instant::now()));
                sent += 1;
            }
        }
        sent
    }

    /// A legacy caller can only control a uniquely identified live session.
    pub async fn send_control(
        &self,
        ctx: &PluginContext,
        peer: DeviceId,
        action: MediaControlAction,
    ) -> Result<(), PluginError> {
        let rows = self.visible_peer_states(ctx);
        let mut matches = rows
            .iter()
            .filter(|r| r.device_id == peer.to_string() && !r.player_id.is_empty());
        let id = matches
            .next()
            .filter(|_| matches.next().is_none())
            .ok_or_else(|| PluginError::Config("player_unavailable".into()))?;
        self.send_control_to(ctx, peer, &id.player_id, action).await
    }

    pub async fn send_control_to(
        &self,
        ctx: &PluginContext,
        peer: DeviceId,
        player_id: &str,
        action: MediaControlAction,
    ) -> Result<(), PluginError> {
        if !allowed(ctx, peer, "send", action.key()) {
            return Err(PluginError::Config("permission_denied".into()));
        }
        if player_id == "legacy" {
            return Err(PluginError::Config("unsupported".into()));
        }
        if player_id.is_empty() || player_id.len() > 512 {
            return Err(PluginError::Config("player_unavailable".into()));
        }
        let request_id = ctx.next_seq();
        let mut msg = MediaControlMsg {
            player_id: player_id.into(),
            request_id,
            action: action.encode() as i32,
            ..Default::default()
        };
        match action {
            MediaControlAction::Seek(t) => {
                msg.seek_position_ms = t;
                msg.track_id = self
                    .snapshots
                    .read()
                    .unwrap()
                    .get(&peer)
                    .and_then(|s| s.states.iter().find(|r| r.player_id == player_id))
                    .map(|r| r.track_id.clone())
                    .unwrap_or_default();
            }
            MediaControlAction::SetVolume(v) => msg.volume_pct = v.min(100),
            _ => {}
        }
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.pending.lock().unwrap();
            if pending.len() >= MAX_PENDING {
                return Err(PluginError::Config("busy".into()));
            }
            pending.insert(
                (peer, request_id),
                Pending {
                    player: player_id.into(),
                    tx,
                },
            );
        }
        let _guard = PendingGuard(&self.pending, peer, request_id);
        timeout(COMMAND_TIMEOUT + Duration::from_secs(2), async {
            ctx.send_message(peer, PLUGIN_ID_MEDIA, MSG_MEDIA_CONTROL, 0, &msg)
                .await?;
            rx.await
                .map_err(|_| PluginError::PeerOffline(peer.to_string()))?
                .map_err(PluginError::Config)
        })
        .await
        .map_err(|_| PluginError::Config("timeout".into()))?
    }

    async fn execute(
        &self,
        ctx: &PluginContext,
        peer: DeviceId,
        msg: &MediaControlMsg,
    ) -> Result<(), &'static str> {
        let action = MediaControlAction::decode(msg)?;
        let generation = ctx.connected_peer(&peer).map(|p| p.conn_id);
        let authorized = || allowed(ctx, peer, "receive", action.key());
        if !authorized() {
            return Err("permission_denied");
        }
        if msg.player_id.is_empty() || msg.player_id.len() > 512 {
            return Err("player_unavailable");
        }
        let _command = self.commands.try_lock().map_err(|_| "busy")?;
        let _sample = self.sampling.lock().await;
        let old = self
            .bridge
            .players()
            .await
            .map_err(|e| code(&e))?
            .into_iter()
            .find(|p| p.player_id == msg.player_id)
            .ok_or("player_unavailable")?;
        if !action.supported(&old) {
            return Err("unsupported");
        }
        if !msg.track_id.is_empty() && old.track_id != msg.track_id {
            return Err("player_unavailable");
        }
        if generation != ctx.connected_peer(&peer).map(|p| p.conn_id) {
            return Err("offline");
        }
        if !authorized() {
            return Err("permission_denied");
        }
        self.bridge
            .execute_targeted(&msg.player_id, action)
            .await
            .map_err(|e| code(&e))?;
        // The platform accepting an asynchronous transport command is not
        // confirmation. Observe the targeted session before sending success.
        loop {
            let players = self.bridge.players().await.map_err(|e| code(&e))?;
            let Some(current) = players.iter().find(|p| p.player_id == msg.player_id) else {
                self.publish(ctx, players, "").await;
                return Err("player_unavailable");
            };
            if action.confirmed(&old, current) {
                self.publish(ctx, players, "").await;
                return Ok(());
            }
            sleep(Duration::from_millis(180)).await;
        }
    }

    fn receive_states(
        &self,
        ctx: &PluginContext,
        peer: DeviceId,
        seq: u64,
        msg: MediaPlayersMsg,
    ) -> Result<(), PluginError> {
        if !allowed(ctx, peer, "receive", "state") {
            return Err(PluginError::AclDenied {
                plugin_id: PLUGIN_ID_MEDIA.into(),
            });
        }
        let mut ids = HashSet::new();
        if msg.players.len() > MAX_PLAYERS
            || msg.players.iter().any(|p| {
                p.player_id.is_empty()
                    || p.player_id.len() > 512
                    || p.track_id.len() > 1024
                    || !ids.insert(&p.player_id)
                    || p.cover_thumbnail.len() > MAX_COVER
                    || [&p.player_name, &p.title, &p.artist, &p.album]
                        .iter()
                        .any(|v| v.len() > 1024)
            })
        {
            return Err(PluginError::InvalidPayload(
                "invalid media session list".into(),
            ));
        }
        let mut states: Vec<_> = msg
            .players
            .into_iter()
            .map(|m| PeerMediaState::from_msg(peer, m))
            .collect();
        if states.is_empty() {
            states.push(PeerMediaState {
                device_id: peer.to_string(),
                error_code: if msg.unavailable.is_empty() {
                    "player_unavailable"
                } else {
                    code(&msg.unavailable)
                }
                .into(),
                playback_state: "stopped".into(),
                ..Default::default()
            });
        }
        let current_conn_id = ctx.connected_peer(&peer).map_or(0, |p| p.conn_id);
        let mut snapshots = self.snapshots.write().unwrap();
        if snapshots
            .get(&peer)
            .is_some_and(|s| s.conn_id == current_conn_id && s.seq >= seq)
        {
            return Ok(());
        }
        for s in &states {
            ctx.emit_ui_event(PluginUiEvent::MediaStateUpdated {
                from_device_id: s.device_id.clone(),
                player_name: s.player_name.clone(),
                title: s.title.clone(),
                artist: s.artist.clone(),
                album: s.album.clone(),
                playback_state: s.playback_state.clone(),
                position_ms: s.position_ms,
                duration_ms: s.duration_ms,
                volume_pct: s.volume_pct,
                muted: s.muted,
            });
        }
        snapshots.insert(
            peer,
            Snapshot {
                conn_id: current_conn_id,
                seq,
                received: Instant::now(),
                states,
            },
        );
        Ok(())
    }
}

fn unpack<T: Message + Default>(env: &PluginEnvelope) -> Result<T, PluginError> {
    T::decode(env.payload.as_ref()).map_err(|e| PluginError::InvalidPayload(e.to_string()))
}

#[async_trait]
impl PeerPlugin for MediaControlPlugin {
    fn id(&self) -> &'static str {
        PLUGIN_ID_MEDIA
    }
    fn is_allowed(&self, acl: &PerPeerAcl) -> bool {
        acl.allows_plugin(PLUGIN_ID_MEDIA)
    }

    async fn on_peer_connected(&self, _ctx: &PluginContext, peer: &ConnectedPeerInfo) {
        self.snapshots.write().unwrap().remove(&peer.device_id);
        self.sent.lock().unwrap().remove(&peer.device_id);
        self.pending
            .lock()
            .unwrap()
            .retain(|(id, _), _| *id != peer.device_id);
    }

    async fn on_peer_disconnected(&self, _ctx: &PluginContext, peer: DeviceId) {
        self.snapshots.write().unwrap().remove(&peer);
        self.sent.lock().unwrap().remove(&peer);
        self.pending
            .lock()
            .unwrap()
            .retain(|(id, _), _| *id != peer);
    }

    async fn on_message(
        &self,
        ctx: &PluginContext,
        peer: DeviceId,
        env: PluginEnvelope,
    ) -> Result<(), PluginError> {
        match env.msg_type {
            MSG_MEDIA_STATE => {
                let mut state: MediaStateMsg = unpack(&env)?;
                // Old peers have no targeted execution support. Never send a
                // new targeted command to one: old decoders discard the ID.
                if state.player_id.is_empty() {
                    state.player_id = "legacy".into();
                    state.can_play_pause = false;
                    state.can_next = false;
                    state.can_previous = false;
                    state.can_seek = false;
                    state.can_volume = false;
                    state.can_mute = false;
                }
                self.receive_states(
                    ctx,
                    peer,
                    env.msg_seq,
                    MediaPlayersMsg {
                        players: vec![state],
                        ..Default::default()
                    },
                )
            }
            MSG_MEDIA_PLAYERS => self.receive_states(ctx, peer, env.msg_seq, unpack(&env)?),
            MSG_MEDIA_CONTROL => {
                let msg: MediaControlMsg = unpack(&env)?;
                if msg.request_id == 0 || msg.player_id.len() > 512 {
                    return Err(PluginError::InvalidPayload(
                        "missing media command target or id".into(),
                    ));
                }
                let result = timeout(COMMAND_TIMEOUT, self.execute(ctx, peer, &msg))
                    .await
                    .unwrap_or(Err("timeout"));
                ctx.send_control_notice(
                    peer,
                    PLUGIN_ID_MEDIA,
                    MSG_MEDIA_RESULT,
                    env.msg_seq,
                    &MediaControlResultMsg {
                        request_id: msg.request_id,
                        player_id: msg.player_id,
                        confirmed: result.is_ok(),
                        error: result.err().unwrap_or_default().into(),
                    },
                )
                .await?;
                Ok(())
            }
            MSG_MEDIA_RESULT => {
                let ack: MediaControlResultMsg = unpack(&env)?;
                let mut pending = self.pending.lock().unwrap();
                let key = (peer, ack.request_id);
                if pending.get(&key).is_some_and(|p| p.player == ack.player_id)
                    && let Some(p) = pending.remove(&key)
                {
                    let _ = p.tx.send(if ack.confirmed && ack.error.is_empty() {
                        Ok(())
                    } else {
                        Err(code(&ack.error).into())
                    });
                }
                Ok(())
            }
            _ => Err(PluginError::InvalidPayload("unknown media message".into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirmations_match_platform_steps_and_track_identity() {
        let original = MediaStateMsg {
            volume_steps: 15,
            volume_pct: 40,
            track_id: "A".into(),
            position_ms: 12_345,
            ..Default::default()
        };
        let mut changed = original.clone();
        changed.volume_pct = 53;
        assert!(MediaControlAction::SetVolume(50).confirmed(&original, &changed));
        assert!(!MediaControlAction::SetVolume(50).confirmed(&original, &original));
        changed.volume_steps = 0;
        assert!(!MediaControlAction::SetVolume(50).confirmed(&original, &changed));
        assert!(MediaControlAction::Seek(12_345).confirmed(&original, &changed));
        assert!(!MediaControlAction::Next.confirmed(&original, &changed));
        changed.track_id = "B".into();
        assert!(!MediaControlAction::Seek(12_345).confirmed(&original, &changed));
        assert!(MediaControlAction::Next.confirmed(&original, &changed));
    }

    #[test]
    fn unknown_actions_or_out_of_bounds_values_do_not_execute() {
        for (action, volume_pct) in [(999, 0), (Wire::MediaControlActionSetVolume as i32, 101)] {
            assert_eq!(
                MediaControlAction::decode(&MediaControlMsg {
                    action,
                    volume_pct,
                    ..Default::default()
                }),
                Err("unsupported")
            );
        }
        let mut live = MediaStateMsg {
            can_seek: true,
            ..Default::default()
        };
        assert!(!MediaControlAction::Seek(0).supported(&live));
        live.duration_ms = 1000;
        assert!(!MediaControlAction::Seek(u64::MAX).supported(&live));
        assert!(MediaControlAction::Seek(512).supported(&live));
    }

    #[test]
    fn reject_untrusted_cover_mime_or_digest() {
        let id = prismlink_protocol::IdentityKeypair::generate().node_id();
        let mut msg = MediaStateMsg {
            player_id: "speaker".into(),
            cover_thumbnail: vec![1, 2, 3].into(),
            cover_mime: "image/png".into(),
            ..Default::default()
        };
        assert!(
            PeerMediaState::from_msg(id, msg.clone())
                .cover_thumbnail
                .is_empty()
        );
        msg.cover_hash = blake3::hash(&msg.cover_thumbnail)
            .as_bytes()
            .to_vec()
            .into();
        assert_eq!(
            PeerMediaState::from_msg(id, msg.clone()).cover_thumbnail,
            [1, 2, 3]
        );
        msg.cover_mime = "image/svg+xml".into();
        assert!(PeerMediaState::from_msg(id, msg).cover_thumbnail.is_empty());
    }

    #[test]
    fn media_is_allowed_honors_block_media_rule() {
        let plugin = MediaControlPlugin::new(Arc::new(NoopMediaBridge));
        let mut acl = PerPeerAcl {
            allow_media_control: true,
            ..Default::default()
        };
        assert!(plugin.is_allowed(&acl));
        acl.rules.insert("block.media".into(), true);
        assert!(!plugin.is_allowed(&acl));
    }
}
