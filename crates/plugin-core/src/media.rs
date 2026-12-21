//! P0 Plugin 5 (`core.media`): Four-platform bidirectional media playback & volume control
//! (Linux MPRIS2/PipeWire, Windows SMTC/WASAPI, macOS CoreAudio + public AppleScript/NX_KEYTYPE,
//! Android MediaSessionManager/AudioManager).

use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use async_trait::async_trait;
use prismlink_protocol::DeviceId;
use prismlink_protocol::proto::{
    MediaControlActionProto, MediaControlMsg, MediaPlaybackStateProto, MediaStateMsg,
    PluginEnvelope,
};
use prost::Message;
use serde::{Deserialize, Serialize};

use crate::{PeerPlugin, PerPeerAcl, PluginContext, PluginError, PluginUiEvent};

pub const PLUGIN_ID_MEDIA: &str = "core.media";
pub const MSG_MEDIA_STATE: u32 = 1;
pub const MSG_MEDIA_CONTROL: u32 = 2;

const MAX_MEDIA_COVER_BYTES: usize = 32 * 1024;
const MAX_MEDIA_COVER_CACHE_ENTRIES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaControlAction {
    PlayPause,
    Next,
    Previous,
    Seek(u64),
    SetVolume(u32),
    ToggleMute,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerMediaState {
    pub device_id: String,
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
}

/// Platform media adapter hook executed when a trusted peer sends a media control command.
#[async_trait]
pub trait MediaPlatformBridge: Send + Sync {
    async fn execute_control(&self, action: MediaControlAction) -> Result<(), String>;
}

pub struct NoopMediaBridge;

#[async_trait]
impl MediaPlatformBridge for NoopMediaBridge {
    async fn execute_control(&self, _action: MediaControlAction) -> Result<(), String> {
        Ok(())
    }
}

type PeerCoverCache = HashMap<(DeviceId, Vec<u8>), Vec<u8>>;

pub struct MediaControlPlugin {
    peer_states: RwLock<HashMap<DeviceId, PeerMediaState>>,
    cover_cache: RwLock<PeerCoverCache>,
    bridge: Arc<dyn MediaPlatformBridge>,
}

impl MediaControlPlugin {
    pub fn new(bridge: Arc<dyn MediaPlatformBridge>) -> Self {
        Self {
            peer_states: RwLock::new(HashMap::new()),
            cover_cache: RwLock::new(HashMap::new()),
            bridge,
        }
    }

    pub fn peer_state(&self, peer_id: &DeviceId) -> Option<PeerMediaState> {
        self.peer_states.read().unwrap().get(peer_id).cloned()
    }

    pub fn all_peer_states(&self) -> Vec<PeerMediaState> {
        self.peer_states.read().unwrap().values().cloned().collect()
    }

    pub fn cached_cover(&self, cover_hash: &[u8]) -> Option<Vec<u8>> {
        self.cover_cache
            .read()
            .unwrap()
            .iter()
            .find(|((_, h), _)| h.as_slice() == cover_hash)
            .map(|(_, bytes)| bytes.clone())
    }

    pub fn cached_cover_for_peer(&self, peer_id: DeviceId, cover_hash: &[u8]) -> Option<Vec<u8>> {
        self.cover_cache
            .read()
            .unwrap()
            .get(&(peer_id, cover_hash.to_vec()))
            .cloned()
    }

    pub async fn broadcast_local_state(&self, ctx: &PluginContext, msg: &MediaStateMsg) -> usize {
        let mut sent = 0usize;
        for peer in ctx.list_connected_peers() {
            if ctx
                .peer_acl(&peer.device_id)
                .is_some_and(|acl| self.is_allowed(&acl))
                && ctx
                    .send_message(peer.device_id, PLUGIN_ID_MEDIA, MSG_MEDIA_STATE, 0, msg)
                    .await
                    .is_ok()
            {
                sent += 1;
            }
        }
        sent
    }

    pub async fn send_control(
        &self,
        ctx: &PluginContext,
        peer_id: DeviceId,
        action: MediaControlAction,
    ) -> Result<(), PluginError> {
        let msg = match action {
            MediaControlAction::PlayPause => MediaControlMsg {
                action: MediaControlActionProto::MediaControlActionPlayPause as i32,
                seek_position_ms: 0,
                volume_pct: 0,
            },
            MediaControlAction::Next => MediaControlMsg {
                action: MediaControlActionProto::MediaControlActionNext as i32,
                seek_position_ms: 0,
                volume_pct: 0,
            },
            MediaControlAction::Previous => MediaControlMsg {
                action: MediaControlActionProto::MediaControlActionPrevious as i32,
                seek_position_ms: 0,
                volume_pct: 0,
            },
            MediaControlAction::Seek(pos_ms) => MediaControlMsg {
                action: MediaControlActionProto::MediaControlActionSeek as i32,
                seek_position_ms: pos_ms,
                volume_pct: 0,
            },
            MediaControlAction::SetVolume(pct) => MediaControlMsg {
                action: MediaControlActionProto::MediaControlActionSetVolume as i32,
                seek_position_ms: 0,
                volume_pct: pct.min(100),
            },
            MediaControlAction::ToggleMute => MediaControlMsg {
                action: MediaControlActionProto::MediaControlActionToggleMute as i32,
                seek_position_ms: 0,
                volume_pct: 0,
            },
        };
        ctx.send_message(peer_id, PLUGIN_ID_MEDIA, MSG_MEDIA_CONTROL, 0, &msg)
            .await?;
        Ok(())
    }
}

#[async_trait]
impl PeerPlugin for MediaControlPlugin {
    fn id(&self) -> &'static str {
        PLUGIN_ID_MEDIA
    }

    fn is_allowed(&self, acl: &PerPeerAcl) -> bool {
        acl.allow_media_control
    }

    async fn on_peer_disconnected(&self, _ctx: &PluginContext, peer_id: DeviceId) {
        self.peer_states.write().unwrap().remove(&peer_id);
        self.cover_cache
            .write()
            .unwrap()
            .retain(|(pid, _), _| *pid != peer_id);
    }

    async fn on_message(
        &self,
        ctx: &PluginContext,
        peer_id: DeviceId,
        env: PluginEnvelope,
    ) -> Result<(), PluginError> {
        match env.msg_type {
            MSG_MEDIA_STATE => {
                let msg = MediaStateMsg::decode(env.payload.as_ref())
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                if msg.cover_thumbnail.len() > MAX_MEDIA_COVER_BYTES {
                    return Err(PluginError::InvalidPayload(
                        "media cover thumbnail exceeds 32 KiB cap".into(),
                    ));
                }
                if msg.cover_hash.len() == 32
                    && !msg.cover_thumbnail.is_empty()
                    && blake3::hash(&msg.cover_thumbnail).as_bytes() == msg.cover_hash.as_ref()
                {
                    let mut cache = self.cover_cache.write().unwrap();
                    if cache.len() >= MAX_MEDIA_COVER_CACHE_ENTRIES {
                        cache.clear();
                    }
                    cache.insert(
                        (peer_id, msg.cover_hash.to_vec()),
                        msg.cover_thumbnail.to_vec(),
                    );
                }
                let playback_state = match MediaPlaybackStateProto::try_from(msg.playback_state)
                    .unwrap_or(MediaPlaybackStateProto::MediaPlaybackStopped)
                {
                    MediaPlaybackStateProto::MediaPlaybackPlaying => "playing",
                    MediaPlaybackStateProto::MediaPlaybackPaused => "paused",
                    MediaPlaybackStateProto::MediaPlaybackStopped => "stopped",
                }
                .to_owned();
                let state = PeerMediaState {
                    device_id: peer_id.to_string(),
                    player_name: msg.player_name.clone(),
                    title: msg.title.clone(),
                    artist: msg.artist.clone(),
                    album: msg.album.clone(),
                    playback_state: playback_state.clone(),
                    position_ms: msg.position_ms,
                    duration_ms: msg.duration_ms,
                    volume_pct: msg.volume_pct.min(100),
                    muted: msg.muted,
                    can_play_pause: msg.can_play_pause,
                    can_next: msg.can_next,
                    can_previous: msg.can_previous,
                    can_seek: msg.can_seek,
                };
                self.peer_states
                    .write()
                    .unwrap()
                    .insert(peer_id, state.clone());
                ctx.emit_ui_event(PluginUiEvent::MediaStateUpdated {
                    from_device_id: peer_id.to_string(),
                    player_name: state.player_name,
                    title: state.title,
                    artist: state.artist,
                    album: state.album,
                    playback_state,
                    position_ms: state.position_ms,
                    duration_ms: state.duration_ms,
                    volume_pct: state.volume_pct,
                    muted: state.muted,
                });
                Ok(())
            }
            MSG_MEDIA_CONTROL => {
                let msg = MediaControlMsg::decode(env.payload.as_ref())
                    .map_err(|e| PluginError::InvalidPayload(e.to_string()))?;
                let action = match MediaControlActionProto::try_from(msg.action)
                    .unwrap_or(MediaControlActionProto::MediaControlActionUnspecified)
                {
                    MediaControlActionProto::MediaControlActionPlayPause => {
                        MediaControlAction::PlayPause
                    }
                    MediaControlActionProto::MediaControlActionNext => MediaControlAction::Next,
                    MediaControlActionProto::MediaControlActionPrevious => {
                        MediaControlAction::Previous
                    }
                    MediaControlActionProto::MediaControlActionSeek => {
                        MediaControlAction::Seek(msg.seek_position_ms)
                    }
                    MediaControlActionProto::MediaControlActionSetVolume => {
                        MediaControlAction::SetVolume(msg.volume_pct.min(100))
                    }
                    MediaControlActionProto::MediaControlActionToggleMute => {
                        MediaControlAction::ToggleMute
                    }
                    MediaControlActionProto::MediaControlActionUnspecified => {
                        return Err(PluginError::InvalidPayload(
                            "unspecified media control action".into(),
                        ));
                    }
                };
                self.bridge
                    .execute_control(action)
                    .await
                    .map_err(PluginError::InvalidPayload)?;
                Ok(())
            }
            other => Err(PluginError::InvalidPayload(format!(
                "unknown core.media msg_type {other}"
            ))),
        }
    }
}
