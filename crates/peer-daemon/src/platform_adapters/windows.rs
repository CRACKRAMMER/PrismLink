//! Bind commands to one SMTC session. WASAPI volume is advertised only if a
//! single audio session can be matched, never by changing the default output.
use super::{
    MediaControlAction as Action, MediaStateMsg, cached_cover_lookup, cached_cover_thumbnail,
    notify_media_changed,
};
use prismlink_protocol::proto::MediaPlaybackStateProto as Playback;
use std::collections::HashMap;
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant};
use tokio::sync::oneshot;
use windows::{
    Foundation::TypedEventHandler,
    Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionMediaProperties as Props,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
        MediaPropertiesChangedEventArgs, PlaybackInfoChangedEventArgs, SessionsChangedEventArgs,
    },
    Storage::Streams::DataReader,
    Win32::{
        Foundation::CloseHandle,
        Media::Audio::{
            AudioSessionStateExpired, IAudioSessionControl2, IAudioSessionManager2,
            IMMDeviceEnumerator, ISimpleAudioVolume, MMDeviceEnumerator, eMultimedia, eRender,
        },
        Storage::Packaging::Appx::GetApplicationUserModelId,
        System::{
            Com::{CLSCTX_ALL, CoCreateInstance},
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
            WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
        },
    },
    core::{Interface, PWSTR, Ref},
};

type Response = Result<Vec<MediaStateMsg>, String>;
type PidIdentityCache = HashMap<u32, (Instant, Option<String>)>;
struct Request {
    operation: Option<(String, Action)>,
    reply: oneshot::Sender<Response>,
}
fn failed<T>(_: T) -> String {
    "execution_failed".into()
}

// Keep COM references in one initialized apartment. Never block Tokio workers
// on WinRT async joins and never accumulate a backlog of expired commands.
async fn request(operation: Option<(String, Action)>) -> Response {
    static WORKER: OnceLock<Option<mpsc::SyncSender<Request>>> = OnceLock::new();
    let sender = WORKER
        .get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel(1);
            std::thread::Builder::new()
                .name("media-session".into())
                .spawn(move || worker(rx))
                .ok()?;
            Some(tx)
        })
        .as_ref()
        .ok_or("unsupported")?;
    let (reply, result) = oneshot::channel();
    sender
        .try_send(Request { operation, reply })
        .map_err(|e| match e {
            mpsc::TrySendError::Full(_) => "busy",
            mpsc::TrySendError::Disconnected(_) => "unsupported",
        })?;
    result.await.map_err(failed)?
}

pub async fn players() -> Response {
    request(None).await
}
pub async fn execute(id: &str, action: Action) -> Result<(), String> {
    request(Some((id.into(), action))).await.map(|_| ())
}

pub fn start_event_watcher() {
    tokio::spawn(async move {
        let _ = request(None).await;
    });
}

fn worker(rx: mpsc::Receiver<Request>) {
    // SAFETY: a dedicated thread, balanced initialization after all session
    // objects are released.
    if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
        return;
    }
    let mut current: Option<Registry> = None;
    loop {
        match rx.recv_timeout(Duration::from_secs(60)) {
            Ok(req) => {
                if req.reply.is_closed() {
                    continue;
                }
                if current.is_none() {
                    current = Manager::RequestAsync()
                        .and_then(|op| op.join())
                        .ok()
                        .map(Registry::new);
                }
                let result = current
                    .as_mut()
                    .ok_or_else(|| "permission_denied".to_owned())
                    .and_then(|registry| registry.handle(&req));
                let _ = req.reply.send(result);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(reg) = current.as_mut() {
                    reg.prune_pid_cache();
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(current);
    unsafe {
        RoUninitialize();
    }
}

struct Entry {
    session: Session,
    id: String,
    app: String,
    playback_token: Option<i64>,
    media_token: Option<i64>,
}

impl Drop for Entry {
    fn drop(&mut self) {
        if let Some(tok) = self.playback_token.take() {
            let _ = self.session.RemovePlaybackInfoChanged(tok);
        }
        if let Some(tok) = self.media_token.take() {
            let _ = self.session.RemoveMediaPropertiesChanged(tok);
        }
    }
}

struct Registry {
    manager: Manager,
    sessions_token: Option<i64>,
    entries: Vec<Entry>,
    pid_cache: PidIdentityCache,
}

impl Drop for Registry {
    fn drop(&mut self) {
        self.entries.clear();
        if let Some(tok) = self.sessions_token.take() {
            let _ = self.manager.RemoveSessionsChanged(tok);
        }
    }
}

impl Registry {
    fn new(manager: Manager) -> Self {
        let handler = TypedEventHandler::new(
            |_sender: Ref<Manager>, _args: Ref<SessionsChangedEventArgs>| {
                notify_media_changed();
                Ok(())
            },
        );
        let sessions_token = manager.SessionsChanged(&handler).ok();
        Self {
            manager,
            sessions_token,
            entries: Vec::new(),
            pid_cache: HashMap::new(),
        }
    }

    fn prune_pid_cache(&mut self) {
        let now = Instant::now();
        self.pid_cache
            .retain(|_, (ts, _)| now.saturating_duration_since(*ts) < Duration::from_secs(30));
    }

    fn handle(&mut self, req: &Request) -> Response {
        self.prune_pid_cache();
        let sessions = self.manager.GetSessions().map_err(failed)?;
        let mut old_entries = std::mem::take(&mut self.entries);
        let mut entries = vec![];
        for i in 0..sessions.Size().map_err(failed)?.min(16) {
            let Ok(session) = sessions.GetAt(i) else {
                continue;
            };
            let Ok(name) = session.SourceAppUserModelId() else {
                continue;
            };
            let app = name.to_string();
            if let Some(pos) = old_entries
                .iter()
                .position(|s| s.session == session && s.app == app)
            {
                entries.push(old_entries.swap_remove(pos));
            } else {
                let id = format!("smtc-{:032x}", rand::random::<u128>());
                let playback_token = session
                    .PlaybackInfoChanged(&TypedEventHandler::new(
                        |_s: Ref<Session>, _a: Ref<PlaybackInfoChangedEventArgs>| {
                            notify_media_changed();
                            Ok(())
                        },
                    ))
                    .ok();
                let media_token = session
                    .MediaPropertiesChanged(&TypedEventHandler::new(
                        |_s: Ref<Session>, _a: Ref<MediaPropertiesChangedEventArgs>| {
                            notify_media_changed();
                            Ok(())
                        },
                    ))
                    .ok();
                entries.push(Entry {
                    session,
                    id,
                    app,
                    playback_token,
                    media_token,
                });
            }
        }
        drop(old_entries);
        self.entries = entries;
        if let Some((id, action)) = &req.operation {
            let idx = self
                .entries
                .iter()
                .position(|p| p.id == *id)
                .ok_or("player_unavailable")?;
            let app = self.entries[idx].app.clone();
            let unique = self.entries.iter().filter(|p| p.app == app).count() == 1;
            let level = if unique {
                audio_session(&app, &mut self.pid_cache)
            } else {
                None
            };
            if req.reply.is_closed() {
                return Err("timeout".into());
            }
            command(&self.entries[idx].session, level, *action)?;
            return Ok(vec![]);
        }
        let mut out = Vec::with_capacity(self.entries.len());
        for idx in 0..self.entries.len() {
            let app = self.entries[idx].app.clone();
            let unique = self.entries.iter().filter(|p| p.app == app).count() == 1;
            let level = if unique {
                audio_session(&app, &mut self.pid_cache)
            } else {
                None
            };
            if let Ok(row) = snapshot(&self.entries[idx], level) {
                out.push(row);
            }
        }
        Ok(out)
    }
}

fn resolve_pid_identity(pid: u32, cache: &mut PidIdentityCache) -> Option<String> {
    if pid == 0 {
        return None;
    }
    let now = Instant::now();
    if let Some((ts, cached)) = cache.get(&pid)
        && now.saturating_duration_since(*ts) < Duration::from_secs(30)
    {
        return cached.clone();
    }
    // SAFETY: PROCESS_QUERY_LIMITED_INFORMATION is read-only. The UTF-16
    // buffers live through the calls and this function owns the handle.
    let resolved = unsafe {
        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)
            .ok()
            .and_then(|process| {
                let mut buf = [0_u16; 1024];
                let mut len = buf.len() as u32;
                let ident =
                    if GetApplicationUserModelId(process, &mut len, Some(PWSTR(buf.as_mut_ptr())))
                        .is_ok()
                    {
                        Some(String::from_utf16_lossy(
                            &buf[..len.saturating_sub(1) as usize],
                        ))
                    } else {
                        len = buf.len() as u32;
                        QueryFullProcessImageNameW(
                            process,
                            PROCESS_NAME_WIN32,
                            PWSTR(buf.as_mut_ptr()),
                            &mut len,
                        )
                        .ok()
                        .and_then(|_| {
                            String::from_utf16_lossy(&buf[..len as usize])
                                .rsplit('\\')
                                .next()
                                .map(str::to_owned)
                        })
                    };
                let _ = CloseHandle(process);
                ident
            })
    };
    if cache.len() >= 128 {
        cache.retain(|_, (ts, _)| now.saturating_duration_since(*ts) < Duration::from_secs(30));
    }
    cache.insert(pid, (now, resolved.clone()));
    resolved
}

fn matches_app(pid: u32, app: &str, cache: &mut PidIdentityCache) -> bool {
    if pid == 0 || app.is_empty() {
        return false;
    }
    resolve_pid_identity(pid, cache).is_some_and(|ident| ident.eq_ignore_ascii_case(app))
}

fn audio_session(app: &str, pid_cache: &mut PidIdentityCache) -> Option<ISimpleAudioVolume> {
    // SAFETY: queried on the MTA worker, interfaces remain on that thread.
    unsafe {
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let device = devices.GetDefaultAudioEndpoint(eRender, eMultimedia).ok()?;
        let manager: IAudioSessionManager2 = device.Activate(CLSCTX_ALL, None).ok()?;
        let list = manager.GetSessionEnumerator().ok()?;
        let mut result = None;
        for index in 0..list.GetCount().ok()? {
            let Ok(session) = list.GetSession(index) else {
                continue;
            };
            let Ok(info) = session.cast::<IAudioSessionControl2>() else {
                continue;
            };
            let Ok(state) = info.GetState() else {
                continue;
            };
            if state == AudioSessionStateExpired {
                continue;
            }
            let Ok(pid) = info.GetProcessId() else {
                continue;
            };
            if matches_app(pid, app, pid_cache) {
                if result.is_some() {
                    return None;
                }
                result = Some(session.cast::<ISimpleAudioVolume>().ok()?);
            }
        }
        result
    }
}

fn art(cache_key: &str, props: &Props) -> Option<Vec<u8>> {
    if let Some(hit) = cached_cover_lookup(cache_key) {
        return Some(hit);
    }
    let stream = props.Thumbnail().ok()?.OpenReadAsync().ok()?.join().ok()?;
    let len = u32::try_from(stream.Size().ok()?).ok()?;
    if len == 0 || len > 2 * 1024 * 1024 {
        return None;
    }
    let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0).ok()?).ok()?;
    if reader.LoadAsync(len).ok()?.join().ok()? != len {
        return None;
    }
    let mut bytes = vec![0; len as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    cached_cover_thumbnail(cache_key, &bytes)
}

fn snapshot(
    entry: &Entry,
    volume: Option<ISimpleAudioVolume>,
) -> windows::core::Result<MediaStateMsg> {
    let session = &entry.session;
    let playback = session.GetPlaybackInfo()?;
    let flags = playback.Controls()?;
    let status = playback.PlaybackStatus()?;
    let metadata = session.TryGetMediaPropertiesAsync()?.join()?;
    // Live streams frequently omit the timeline but still support playback.
    let timeline = session.GetTimelineProperties().ok();
    let duration_ms = timeline
        .as_ref()
        .and_then(|t| t.EndTime().ok())
        .map_or(0, |span| span.Duration.max(0) as u64 / 10_000);
    let position_ms = timeline
        .as_ref()
        .and_then(|t| t.Position().ok())
        .map_or(0, |span| span.Duration.max(0) as u64 / 10_000);
    let mut row = MediaStateMsg {
        player_id: entry.id.clone(),
        player_name: entry.app.clone(),
        title: metadata.Title()?.to_string(),
        album: metadata.AlbumTitle()?.to_string(),
        artist: metadata.Artist()?.to_string(),
        playback_state: match status {
            Status::Playing => Playback::MediaPlaybackPlaying,
            Status::Paused => Playback::MediaPlaybackPaused,
            _ => Playback::MediaPlaybackStopped,
        } as i32,
        can_play_pause: flags.IsPlayPauseToggleEnabled()?
            || if status == Status::Playing {
                flags.IsPauseEnabled()?
            } else {
                flags.IsPlayEnabled()?
            },
        can_next: flags.IsNextEnabled()?,
        can_previous: flags.IsPreviousEnabled()?,
        can_seek: duration_ms > 0 && flags.IsPlaybackPositionEnabled()?,
        position_ms,
        duration_ms,
        ..Default::default()
    };
    row.track_id = format!("{}:{}", row.artist, row.title)
        .chars()
        .take(200)
        .collect();
    let cover_key = format!("win|{}|{}|{}", entry.app, row.album, row.track_id);
    if let Some(bytes) = art(&cover_key, &metadata) {
        row.cover_mime = "image/jpeg".into();
        row.cover_thumbnail = bytes.into();
    }
    if let Some(v) = volume {
        // SAFETY: the interface was retrieved for this single matching audio session.
        unsafe {
            if let Ok(level) = v.GetMasterVolume() {
                row.can_volume = true;
                row.volume_pct = (level * 100.).round().clamp(0., 100.) as u32;
            }
            if let Ok(mute) = v.GetMute() {
                row.can_mute = true;
                row.muted = mute.as_bool();
            }
        }
    }
    Ok(row)
}

fn command(
    session: &Session,
    volume: Option<ISimpleAudioVolume>,
    action: Action,
) -> Result<(), String> {
    let op = match action {
        Action::Play | Action::Pause => {
            let info = session.GetPlaybackInfo().map_err(failed)?;
            let controls = info.Controls().map_err(failed)?;
            let playing = info.PlaybackStatus().map_err(failed)? == Status::Playing;
            if (action == Action::Play) == playing {
                return Ok(());
            }
            if action == Action::Play && controls.IsPlayEnabled().map_err(failed)? {
                session.TryPlayAsync()
            } else if action == Action::Pause && controls.IsPauseEnabled().map_err(failed)? {
                session.TryPauseAsync()
            } else if controls.IsPlayPauseToggleEnabled().map_err(failed)? {
                session.TryTogglePlayPauseAsync()
            } else {
                return Err("unsupported".into());
            }
        }
        Action::PlayPause => {
            let info = session.GetPlaybackInfo().map_err(failed)?;
            let controls = info.Controls().map_err(failed)?;
            if controls.IsPlayPauseToggleEnabled().map_err(failed)? {
                session.TryTogglePlayPauseAsync()
            } else {
                let playing = info.PlaybackStatus().map_err(failed)? == Status::Playing;
                if playing && controls.IsPauseEnabled().map_err(failed)? {
                    session.TryPauseAsync()
                } else if !playing && controls.IsPlayEnabled().map_err(failed)? {
                    session.TryPlayAsync()
                } else {
                    return Err("unsupported".into());
                }
            }
        }
        Action::Next => session.TrySkipNextAsync(),
        Action::Previous => session.TrySkipPreviousAsync(),
        Action::Seek(ms) => session.TryChangePlaybackPositionAsync(
            i64::try_from(ms)
                .ok()
                .and_then(|n| n.checked_mul(10_000))
                .ok_or("unsupported")?,
        ),
        _ => {
            let v = volume.ok_or("unsupported")?;
            // SAFETY: session-local controls, null optional event context.
            return unsafe {
                if let Action::SetVolume(pct) = action {
                    v.SetMasterVolume(pct.min(100) as f32 / 100., std::ptr::null())
                } else {
                    let mute = action == Action::Mute
                        || action == Action::ToggleMute && !v.GetMute().map_err(failed)?.as_bool();
                    v.SetMute(mute, std::ptr::null())
                }
            }
            .map_err(failed);
        }
    };
    if op.and_then(|op| op.join()).map_err(failed)? {
        Ok(())
    } else {
        Err("unsupported".into())
    }
}
