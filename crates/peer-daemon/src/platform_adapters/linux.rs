//! MPRIS addresses are unique D-Bus owners, not mutable well-known names.
//! A disappeared player cannot cause an operation to fall back to another.
use super::{MediaControlAction as Action, MediaStateMsg, thumbnail};
use base64::Engine;
use prismlink_protocol::proto::MediaPlaybackStateProto as Playback;
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::Duration,
};
use tokio::sync::Mutex as AsyncMutex;
use zbus::{
    Connection, Proxy,
    fdo::DBusProxy,
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue},
};
const PATH: &str = "/org/mpris/MediaPlayer2";
const IFACE: &str = "org.mpris.MediaPlayer2.Player";
type Properties = HashMap<String, OwnedValue>;
type SavedVolumes = HashMap<String, f64>;
fn volumes() -> &'static Mutex<SavedVolumes> {
    static V: OnceLock<Mutex<SavedVolumes>> = OnceLock::new();
    V.get_or_init(Default::default)
}
fn cached_bus() -> &'static AsyncMutex<Option<Connection>> {
    static BUS: OnceLock<AsyncMutex<Option<Connection>>> = OnceLock::new();
    BUS.get_or_init(|| AsyncMutex::new(None))
}
async fn session_bus() -> Result<Connection, String> {
    let mut guard = cached_bus().lock().await;
    if let Some(conn) = guard.as_ref() {
        return Ok(conn.clone());
    }
    let conn = Connection::session().await.map_err(failed)?;
    *guard = Some(conn.clone());
    Ok(conn)
}
async fn invalidate_bus() {
    *cached_bus().lock().await = None;
}
fn failed<T>(_: T) -> String {
    "execution_failed".into()
}
fn gone<T>(_: T) -> String {
    "player_unavailable".into()
}

async fn owners(bus: &Connection) -> Result<Vec<(String, String)>, String> {
    let dbus = DBusProxy::new(bus).await.map_err(failed)?;
    let mut ids = vec![];
    for name in dbus.list_names().await.map_err(failed)? {
        let Some(label) = name.as_str().strip_prefix("org.mpris.MediaPlayer2.") else {
            continue;
        };
        if let Ok(owner) = dbus.get_name_owner(name.inner().clone()).await
            && !ids
                .iter()
                .any(|(id, _): &(String, String)| id == owner.as_str())
        {
            ids.push((owner.to_string(), label.to_owned()));
            if ids.len() == 16 {
                break;
            }
        }
    }
    volumes()
        .lock()
        .unwrap()
        .retain(|id, _| ids.iter().any(|(owner, _)| id == owner));
    Ok(ids)
}

async fn read_player(bus: &Connection, id: &str, name: &str) -> Result<MediaStateMsg, String> {
    let props = Proxy::new(bus, id, PATH, "org.freedesktop.DBus.Properties")
        .await
        .map_err(gone)?;
    let mut fields: Properties = props.call("GetAll", &(IFACE,)).await.map_err(gone)?;
    let mut metadata: Properties = fields
        .remove("Metadata")
        .and_then(|v| v.try_into().ok())
        .unwrap_or_default();
    let track_id = metadata
        .remove("mpris:trackid")
        .and_then(|v| OwnedObjectPath::try_from(v).ok())
        .map(|p| p.to_string())
        .unwrap_or_default();
    let artist = metadata
        .remove("xesam:artist")
        .and_then(|v| Vec::<String>::try_from(v).ok())
        .unwrap_or_default()
        .join(", ");
    let string = |key: &str| {
        metadata
            .get(key)
            .and_then(|v| <&str>::try_from(v).ok())
            .unwrap_or_default()
            .to_string()
    };
    let volume = fields
        .get("Volume")
        .and_then(|v| f64::try_from(v).ok())
        .filter(|v| v.is_finite() && *v >= 0.);
    let playback = fields
        .get("PlaybackStatus")
        .and_then(|v| <&str>::try_from(v).ok());
    let flag = |key: &str| {
        fields
            .get(key)
            .and_then(|v| bool::try_from(v).ok())
            .unwrap_or(false)
    };
    let micros = |map: &Properties, key: &str| {
        map.get(key)
            .and_then(|v| i64::try_from(v).ok())
            .unwrap_or(0)
            .max(0) as u64
            / 1000
    };
    let control = flag("CanControl");
    let mut msg = MediaStateMsg {
        player_id: id.into(),
        player_name: name.into(),
        artist,
        title: string("xesam:title"),
        album: string("xesam:album"),
        position_ms: micros(&fields, "Position"),
        duration_ms: micros(&metadata, "mpris:length"),
        playback_state: match playback {
            Some("Playing") => Playback::MediaPlaybackPlaying,
            Some("Paused") => Playback::MediaPlaybackPaused,
            _ => Playback::MediaPlaybackStopped,
        } as i32,
        volume_pct: (volume.unwrap_or_default() * 100.).round().clamp(0., 100.) as u32,
        muted: volume == Some(0.),
        can_play_pause: control
            && flag(if playback == Some("Playing") {
                "CanPause"
            } else {
                "CanPlay"
            }),
        can_next: control && flag("CanGoNext"),
        can_previous: control && flag("CanGoPrevious"),
        can_volume: control && volume.is_some(),
        can_mute: control && volume.is_some(),
        can_seek: control
            && flag("CanSeek")
            && !track_id.is_empty()
            && micros(&metadata, "mpris:length") > 0,
        track_id,
        ..Default::default()
    };
    // Never dereference untrusted file:// paths or network URLs from metadata.
    if let Some(url) = metadata
        .get("mpris:artUrl")
        .and_then(|v| <&str>::try_from(v).ok())
        && url.len() <= 3 * 1024 * 1024
        && url.starts_with("data:image/")
        && let Some((_, data)) = url.split_once(";base64,")
        && let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(data)
        && let Ok(Some(cover)) = tokio::task::spawn_blocking(move || thumbnail(&raw)).await
    {
        msg.cover_thumbnail = cover.into();
        msg.cover_mime = "image/jpeg".into();
    }
    Ok(msg)
}

pub async fn players() -> Result<Vec<MediaStateMsg>, String> {
    let bus = session_bus().await?;
    let owner_list = match owners(&bus).await {
        Ok(list) => list,
        Err(_) => {
            invalidate_bus().await;
            let bus = session_bus().await?;
            owners(&bus).await?
        }
    };
    let mut rows = vec![];
    for (id, name) in owner_list {
        if let Ok(Ok(row)) =
            tokio::time::timeout(Duration::from_millis(400), read_player(&bus, &id, &name)).await
        {
            rows.push(row);
        }
    }
    rows.sort_by(|a, b| a.player_id.cmp(&b.player_id));
    Ok(rows)
}

pub async fn execute(id: &str, action: Action) -> Result<(), String> {
    let bus = session_bus().await?;
    let owner_list = match owners(&bus).await {
        Ok(list) => list,
        Err(_) => {
            invalidate_bus().await;
            let bus = session_bus().await?;
            owners(&bus).await?
        }
    };
    if !owner_list.iter().any(|(owner, _)| id == owner) {
        return Err("player_unavailable".into());
    }
    let p = Proxy::new(&bus, id, PATH, IFACE).await.map_err(gone)?;
    match action {
        Action::Play | Action::Pause | Action::PlayPause | Action::Next | Action::Previous => {
            let method = match action {
                Action::Play => "Play",
                Action::Pause => "Pause",
                Action::PlayPause => "PlayPause",
                Action::Next => "Next",
                _ => "Previous",
            };
            p.call::<_, _, ()>(method, &()).await.map_err(failed)
        }
        Action::Seek(t) => {
            let metadata: Properties = p.get_property("Metadata").await.map_err(gone)?;
            let track: &ObjectPath<'_> = metadata
                .get("mpris:trackid")
                .and_then(|v| v.try_into().ok())
                .ok_or("unsupported")?;
            let micros = i64::try_from(t)
                .ok()
                .and_then(|t| t.checked_mul(1000))
                .ok_or("unsupported")?;
            p.call::<_, _, ()>("SetPosition", &(track, micros))
                .await
                .map_err(failed)
        }
        Action::SetVolume(v) => p
            .set_property("Volume", f64::from(v) / 100.)
            .await
            .map_err(failed),
        Action::Mute | Action::Unmute | Action::ToggleMute => {
            let current: f64 = p.get_property("Volume").await.map_err(failed)?;
            let mute = action == Action::Mute || action == Action::ToggleMute && current > 0.;
            if mute == (current == 0.) {
                return Ok(());
            }
            let target = if mute {
                volumes().lock().unwrap().insert(id.into(), current);
                0.
            } else {
                volumes().lock().unwrap().get(id).copied().unwrap_or(0.5)
            };
            p.set_property("Volume", target).await.map_err(failed)
        }
    }
}
