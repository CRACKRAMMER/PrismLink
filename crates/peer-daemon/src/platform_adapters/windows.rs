//! Bind commands to one SMTC session. WASAPI volume is advertised only if a
//! single audio session can be matched, never by changing the default output.
use super::{MediaControlAction as Action, MediaStateMsg, thumbnail};
use prismlink_protocol::proto::MediaPlaybackStateProto as Playback;
use std::sync::{OnceLock, mpsc};
use std::time::Duration;
use tokio::sync::oneshot;
use windows::{
    Media::Control::{
        GlobalSystemMediaTransportControlsSession as Session,
        GlobalSystemMediaTransportControlsSessionManager as Manager,
        GlobalSystemMediaTransportControlsSessionMediaProperties as Props,
        GlobalSystemMediaTransportControlsSessionPlaybackStatus as Status,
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
    core::{Interface, PWSTR},
};

type Response = Result<Vec<MediaStateMsg>, String>;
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

fn worker(rx: mpsc::Receiver<Request>) {
    // SAFETY: a dedicated thread, balanced initialization after all session
    // objects are released.
    if unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_err() {
        return;
    }
    let mut current = None;
    loop {
        match rx.recv_timeout(Duration::from_secs(15)) {
            Ok(req) => {
                if req.reply.is_closed() {
                    continue;
                }
                if current.is_none() {
                    current =
                        Manager::RequestAsync()
                            .and_then(|op| op.join())
                            .ok()
                            .map(|manager| Registry {
                                manager,
                                entries: Vec::new(),
                            });
                }
                let result = current
                    .as_mut()
                    .ok_or_else(|| "permission_denied".to_owned())
                    .and_then(|registry| registry.handle(&req));
                let _ = req.reply.send(result);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => current = None,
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
}
struct Registry {
    manager: Manager,
    entries: Vec<Entry>,
}
impl Registry {
    fn handle(&mut self, req: &Request) -> Response {
        let sessions = self.manager.GetSessions().map_err(failed)?;
        let mut entries = vec![];
        for i in 0..sessions.Size().map_err(failed)?.min(16) {
            let Ok(session) = sessions.GetAt(i) else {
                continue;
            };
            let Ok(name) = session.SourceAppUserModelId() else {
                continue;
            };
            let app = name.to_string();
            let id = self
                .entries
                .iter()
                .find(|s| s.session == session && s.app == app)
                .map(|s| s.id.clone())
                .unwrap_or_else(|| format!("smtc-{:032x}", rand::random::<u128>()));
            entries.push(Entry { session, id, app });
        }
        self.entries = entries;
        let volume = |s: &Entry| {
            if self.entries.iter().filter(|p| p.app == s.app).count() != 1 {
                return None;
            }
            audio_session(&s.app)
        };
        if let Some((id, action)) = &req.operation {
            let entry = self
                .entries
                .iter()
                .find(|p| p.id == *id)
                .ok_or("player_unavailable")?;
            let level = volume(entry);
            if req.reply.is_closed() {
                return Err("timeout".into());
            }
            command(&entry.session, level, *action)?;
            return Ok(vec![]);
        }
        Ok(self
            .entries
            .iter()
            .filter_map(|entry| snapshot(entry, volume(entry)).ok())
            .collect())
    }
}

fn matches_app(pid: u32, app: &str) -> bool {
    if pid == 0 || app.is_empty() {
        return false;
    }
    // SAFETY: PROCESS_QUERY_LIMITED_INFORMATION is read-only. The UTF-16
    // buffers live through the calls and this function owns the handle.
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut buf = [0_u16; 1024];
        let mut len = buf.len() as u32;
        let matched = if GetApplicationUserModelId(process, &mut len, Some(PWSTR(buf.as_mut_ptr())))
            .is_ok()
        {
            String::from_utf16_lossy(&buf[..len.saturating_sub(1) as usize])
                .eq_ignore_ascii_case(app)
        } else {
            len = buf.len() as u32;
            QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
            .is_ok()
                && String::from_utf16_lossy(&buf[..len as usize])
                    .rsplit('\\')
                    .next()
                    .is_some_and(|exe| exe.eq_ignore_ascii_case(app))
        };
        let _ = CloseHandle(process);
        matched
    }
}

fn audio_session(app: &str) -> Option<ISimpleAudioVolume> {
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
            if matches_app(pid, app) {
                if result.is_some() {
                    return None;
                }
                result = Some(session.cast::<ISimpleAudioVolume>().ok()?);
            }
        }
        result
    }
}

fn art(props: &Props) -> Option<Vec<u8>> {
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
    thumbnail(&bytes)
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
    if let Some(bytes) = art(&metadata) {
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
