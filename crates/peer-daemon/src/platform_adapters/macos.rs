//! Public automation dictionaries for running Music and Spotify instances.
//! No private MediaRemote API, synthetic system keys or default-volume fallback.
use super::{MediaControlAction as Action, MediaStateMsg, subproc_semaphore, thumbnail};
use base64::Engine;
use prismlink_protocol::proto::MediaPlaybackStateProto as Playback;
use serde::Deserialize;
use std::{
    collections::HashMap,
    process::Stdio,
    sync::{Mutex, OnceLock},
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command};

// The program is constant. All input is passed as argv and never interpreted
// as code or an application name. Bind to the PID, so a closed application
// cannot be reopened by a stale command.
const SCRIPT: &str = r#"
ObjC.import("AppKit")
function run(args) {
    const target=args[0], command=args[1], value=Number(args[2])
    const running=$.NSWorkspace.sharedWorkspace.runningApplications
    const rows=[]
    let error="player_unavailable"
    for(let i=0;i<running.count;i++){
        const instance=running.objectAtIndex(i)
        const bundle=ObjC.unwrap(instance.bundleIdentifier)
        if(bundle!=="com.apple.Music" && bundle!=="com.spotify.client") continue
        if($.NSRunningApplication.runningApplicationsWithBundleIdentifier(bundle).count!==1){
            error="unsupported"
            continue
        }
        const pid=instance.processIdentifier
        const id=bundle+":"+pid
        if(target && id!==target) continue
        try{
            const app=Application(pid)
            if(!app.running())continue
            if(target){
                switch(command){
                    case "play":app.play();break
                    case "pause":app.pause();break
                    case "play_pause":app.playpause();break
                    case "next":app.nextTrack();break
                    case "previous":app.previousTrack();break
                    case "seek":app.playerPosition=value/1000;break
                    case "volume":app.soundVolume=value;break
                    default:return JSON.stringify({error:"unsupported",rows:[]})
                }
                return JSON.stringify({rows:[]})
            }
            const status=String(app.playerState())
            if(status!=="playing" && status!=="paused")continue
            const track=app.currentTrack()
            const music=bundle==="com.apple.Music"
            let art=""
            if(music){
                try{
                    const script=$.NSAppleScript.alloc.initWithSource('tell application "Music" to get raw data of artwork 1 of current track')
                    const data=script.executeAndReturnError(null).data
                    if(data.length>0 && data.length<=2097152)art=ObjC.unwrap(data.base64EncodedStringWithOptions(0))
                }catch(_){}
            }
            const rawPos=Number(app.playerPosition())
            const rawDur=Number(track.duration())
            const rawVol=Number(app.soundVolume())
            rows.push({id,player:music?"Music":"Spotify",title:String(track.name()||""),
                artist:String(track.artist()||""), album:String(track.album()||""),
                track:String(music?track.persistentID():track.id()),playing:status==="playing",
                position:Number.isFinite(rawPos)?Math.max(0,Math.round(rawPos*1000)):0,
                duration:Number.isFinite(rawDur)?Math.max(0,Math.round(rawDur*(music?1000:1))):0,
                volume:Number.isFinite(rawVol)?Math.min(100,Math.max(0,Math.round(rawVol))):0,art})
        }catch(e){
            error=e.errorNumber===-1743?"permission_denied":"execution_failed"
        }
    }
    return JSON.stringify({error:rows.length||(!target&&error==="player_unavailable")?"":error,rows})
}
"#;

#[derive(Deserialize)]
struct Row {
    id: String,
    player: String,
    title: String,
    artist: String,
    album: String,
    track: String,
    playing: bool,
    position: u64,
    duration: u64,
    volume: u32,
    art: String,
}
#[derive(Deserialize)]
struct ResultRows {
    #[serde(default)]
    error: String,
    rows: Vec<Row>,
}

async fn run(id: &str, command: &str, value: u64) -> Result<Vec<Row>, String> {
    let _permit = subproc_semaphore()
        .try_acquire_owned()
        .map_err(|_| "busy")?;
    let mut child = Command::new("/usr/bin/osascript")
        .args([
            "-l",
            "JavaScript",
            "-e",
            SCRIPT,
            "--",
            id,
            command,
            &value.to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| "unsupported")?;
    let mut stdout = child
        .stdout
        .take()
        .ok_or("execution_failed")?
        .take(3 * 1024 * 1024);
    let mut bytes = Vec::new();
    tokio::time::timeout(Duration::from_secs(2), async {
        stdout
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| "execution_failed")?;
        if bytes.len() >= 3 * 1024 * 1024
            || !child
                .wait()
                .await
                .map_err(|_| "execution_failed")?
                .success()
        {
            return Err("execution_failed");
        }
        Ok(())
    })
    .await
    .map_err(|_| "timeout")??;
    let result: ResultRows = serde_json::from_slice(&bytes).map_err(|_| "execution_failed")?;
    if !result.error.is_empty() {
        return Err(result.error);
    }
    Ok(result.rows)
}

fn levels() -> &'static Mutex<HashMap<String, u32>> {
    static LEVELS: OnceLock<Mutex<HashMap<String, u32>>> = OnceLock::new();
    LEVELS.get_or_init(Default::default)
}

pub async fn players() -> Result<Vec<MediaStateMsg>, String> {
    let rows = run("", "list", 0).await?;
    levels()
        .lock()
        .unwrap()
        .retain(|id, _| rows.iter().any(|row| row.id == *id));
    tokio::task::spawn_blocking(move || {
        rows.into_iter()
            .map(|p| {
                let mut row = MediaStateMsg {
                    player_id: p.id,
                    player_name: p.player,
                    title: p.title,
                    artist: p.artist,
                    album: p.album,
                    track_id: p.track,
                    playback_state: if p.playing {
                        Playback::MediaPlaybackPlaying
                    } else {
                        Playback::MediaPlaybackPaused
                    } as i32,
                    position_ms: p.position,
                    duration_ms: p.duration,
                    volume_pct: p.volume,
                    muted: p.volume == 0,
                    can_volume: true,
                    can_mute: true,
                    can_seek: p.duration > 0,
                    can_play_pause: true,
                    can_next: true,
                    can_previous: true,
                    ..Default::default()
                };
                if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(p.art)
                    && let Some(img) = thumbnail(&raw)
                {
                    row.cover_thumbnail = img.into();
                    row.cover_mime = "image/jpeg".into();
                }
                row
            })
            .collect()
    })
    .await
    .map_err(|_| "execution_failed".into())
}

pub async fn execute(id: &str, action: Action) -> Result<(), String> {
    let (name, value) = match action {
        Action::Play => ("play", 0),
        Action::Pause => ("pause", 0),
        Action::PlayPause => ("play_pause", 0),
        Action::Next => ("next", 0),
        Action::Previous => ("previous", 0),
        Action::Seek(t) => ("seek", t),
        Action::SetVolume(v) => ("volume", u64::from(v.min(100))),
        Action::Mute | Action::Unmute | Action::ToggleMute => {
            let state = run("", "list", 0)
                .await?
                .into_iter()
                .find(|s| s.id == id)
                .ok_or("player_unavailable")?;
            let mute = action == Action::Mute || action == Action::ToggleMute && state.volume > 0;
            if mute == (state.volume == 0) {
                return Ok(());
            }
            let level = if mute {
                levels().lock().unwrap().insert(id.into(), state.volume);
                0
            } else {
                levels().lock().unwrap().get(id).copied().unwrap_or(50)
            };
            ("volume", u64::from(level))
        }
    };
    run(id, name, value).await.map(|_| ())
}
