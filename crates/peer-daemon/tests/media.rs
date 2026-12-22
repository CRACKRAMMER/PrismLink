//! Exercise the real authenticated control plane, with two independently
//! addressable media sessions on both ends and no remote desktop access.
use async_trait::async_trait;
use prismlink_peer_daemon::{PeerDaemon, PeerDaemonOptions};
use prismlink_plugin_core::{
    IncomingRemotePolicy, MediaControlAction as Action, MediaPlatformBridge, PeerMediaState,
    PerPeerAcl, PluginError,
};
use prismlink_protocol::proto::{MediaPlaybackStateProto as Playback, MediaStateMsg};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

struct Sandbox(PathBuf);
impl Sandbox {
    fn new() -> Self {
        let dir =
            std::env::temp_dir().join(format!("prismlink-media-{:032x}", rand::random::<u128>()));
        std::fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    async fn spawn(&self, name: &str, bridge: Arc<dyn MediaPlatformBridge>) -> Arc<PeerDaemon> {
        let mut options = PeerDaemonOptions::for_data_dir(self.0.join(name), name);
        options.collaboration_enabled_override = Some(true);
        options.bind_addr = "127.0.0.1:0".parse().unwrap();
        options.media_bridge = Some(bridge);
        options.supports_remote_host = false;
        PeerDaemon::start(options).await.unwrap()
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
struct Players(Mutex<Vec<MediaStateMsg>>);
impl Players {
    fn two() -> Arc<Self> {
        Arc::new(Self(Mutex::new(
            ["music", "browser"]
                .map(|id| MediaStateMsg {
                    player_id: id.into(),
                    player_name: id.into(),
                    title: "Track".into(),
                    track_id: "first".into(),
                    playback_state: Playback::MediaPlaybackPlaying as i32,
                    can_play_pause: true,
                    can_next: true,
                    can_seek: id == "music",
                    can_volume: true,
                    can_mute: true,
                    duration_ms: 180000,
                    volume_pct: 70,
                    ..Default::default()
                })
                .into(),
        )))
    }
}
#[async_trait]
impl MediaPlatformBridge for Players {
    async fn players(&self) -> Result<Vec<MediaStateMsg>, String> {
        Ok(self.0.lock().unwrap().clone())
    }
    async fn execute_targeted(&self, id: &str, action: Action) -> Result<(), String> {
        let mut sessions = self.0.lock().unwrap();
        let p = sessions
            .iter_mut()
            .find(|p| p.player_id == id)
            .ok_or("player_unavailable")?;
        match action {
            Action::Play => p.playback_state = Playback::MediaPlaybackPlaying as i32,
            Action::Pause => p.playback_state = Playback::MediaPlaybackPaused as i32,
            Action::Next => p.track_id = "second".into(),
            Action::Seek(ms) => p.position_ms = ms,
            Action::SetVolume(pct) => p.volume_pct = pct,
            Action::Mute => p.muted = true,
            Action::Unmute => p.muted = false,
            _ => return Err("unsupported".into()),
        }
        Ok(())
    }
}
fn rows(d: &PeerDaemon) -> Vec<PeerMediaState> {
    d.media().visible_peer_states(d.plugin_bus().context())
}
async fn wait_until(test: impl Fn() -> bool) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !test() {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("timed out waiting for live media state");
}
async fn pair(a: &PeerDaemon, b: &PeerDaemon) {
    b.connect_to_peer(a.listen_addr(), None, Some(a.issue_pairing_pin()), false)
        .await
        .unwrap();
    wait_until(|| a.connections().connected_count() == 1 && b.connections().connected_count() == 1)
        .await;
    for d in [a, b] {
        d.media()
            .refresh_local_states(d.plugin_bus().context())
            .await;
    }
}
async fn control(
    source: &PeerDaemon,
    target: &PeerDaemon,
    id: &str,
    action: Action,
) -> Result<(), PluginError> {
    source
        .media()
        .send_control_to(
            source.plugin_bus().context(),
            target.device_id(),
            id,
            action,
        )
        .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn selected_session_ack_directional_revocation_and_loss() {
    let tmp = Sandbox::new();
    let left = Players::two();
    let right = Players::two();
    let a = tmp.spawn("a", left.clone()).await;
    let b = tmp.spawn("b", right.clone()).await;
    pair(&a, &b).await;
    wait_until(|| rows(&a).len() == 2 && rows(&b).len() == 2).await;
    assert!(
        a.media()
            .send_control(a.plugin_bus().context(), b.device_id(), Action::Pause)
            .await
            .is_err()
    );
    let (one, two) = tokio::join!(
        control(&a, &b, "music", Action::Pause),
        control(&b, &a, "browser", Action::Pause)
    );
    one.unwrap();
    two.unwrap();
    wait_until(|| {
        rows(&a)
            .iter()
            .any(|p| p.player_id == "music" && p.playback_state == "paused")
    })
    .await;
    assert_eq!(
        right.0.lock().unwrap()[1].playback_state(),
        Playback::MediaPlaybackPlaying
    );
    assert_eq!(
        left.0.lock().unwrap()[0].playback_state(),
        Playback::MediaPlaybackPlaying
    );

    let mut acl = PerPeerAcl {
        incoming_remote_control: IncomingRemotePolicy::Deny,
        ..Default::default()
    };
    acl.rules.insert("media.receive.play".into(), false);
    b.update_peer_acl(a.device_id(), acl.clone()).unwrap();
    assert!(
        control(&a, &b, "music", Action::Play)
            .await
            .unwrap_err()
            .to_string()
            .contains("permission_denied")
    );
    control(&b, &a, "browser", Action::Play).await.unwrap();
    assert!(
        control(&a, &b, "browser", Action::Seek(5000))
            .await
            .unwrap_err()
            .to_string()
            .contains("unsupported")
    );
    for action in [
        Action::Seek(5000),
        Action::SetVolume(33),
        Action::Mute,
        Action::Unmute,
        Action::Next,
    ] {
        control(&a, &b, "music", action).await.unwrap();
    }
    acl.rules.insert("media.send.volume".into(), false);
    acl.rules.insert("media.receive.state".into(), false);
    b.update_peer_acl(a.device_id(), acl).unwrap();
    assert!(rows(&b).is_empty());
    assert!(
        control(&b, &a, "browser", Action::SetVolume(50))
            .await
            .is_err()
    );
    right.0.lock().unwrap().remove(0);
    assert!(
        control(&a, &b, "music", Action::Next)
            .await
            .unwrap_err()
            .to_string()
            .contains("player_unavailable")
    );
    assert_eq!(right.0.lock().unwrap()[0].track_id, "first");
    right.0.lock().unwrap().clear();
    b.media()
        .refresh_local_states(b.plugin_bus().context())
        .await;
    wait_until(|| {
        rows(&a)
            .first()
            .is_some_and(|p| p.error_code == "player_unavailable")
    })
    .await;
    assert_eq!(
        a.media_broker().constructed_count() + b.media_broker().constructed_count(),
        0
    );
}

/// A callback returning "accepted" without the target state changing must not
/// produce success. Disconnect also releases the outstanding response waiter.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn transport_success_does_not_confirm_execution() {
    struct Unresponsive(tokio::sync::Notify);
    #[async_trait]
    impl MediaPlatformBridge for Unresponsive {
        async fn players(&self) -> Result<Vec<MediaStateMsg>, String> {
            Ok(vec![MediaStateMsg {
                player_id: "radio".into(),
                can_play_pause: true,
                playback_state: Playback::MediaPlaybackPlaying as i32,
                ..Default::default()
            }])
        }
        async fn execute_targeted(&self, _: &str, _: Action) -> Result<(), String> {
            self.0.notify_one();
            Ok(())
        }
    }
    let tmp = Sandbox::new();
    let bridge = Arc::new(Unresponsive(tokio::sync::Notify::new()));
    let a = tmp.spawn("observer", Players::two()).await;
    let b = tmp.spawn("speaker", bridge.clone()).await;
    pair(&a, &b).await;
    let command = control(&a, &b, "radio", Action::Pause);
    tokio::pin!(command);
    tokio::select! {
        result=&mut command=>panic!("confirmed before callback {result:?}"),
        _=bridge.0.notified()=>{},
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(175), &mut command)
            .await
            .is_err()
    );
    a.revoke_peer(b.device_id()).unwrap();
    let result = tokio::time::timeout(Duration::from_secs(2), command)
        .await
        .expect("pending command should terminate on disconnect");
    assert!(result.is_err());
    assert!(rows(&a).is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disabling_state_sharing_clears_remote_cards_before_next_poll() {
    let tmp = Sandbox::new();
    let source = Players::two();
    let a = tmp.spawn("source", source.clone()).await;
    let b = tmp.spawn("receiver", Players::two()).await;
    pair(&a, &b).await;
    wait_until(|| rows(&a).len() == 2 && rows(&b).len() == 2).await;
    let mut acl = PerPeerAcl::default();
    acl.rules.insert("media.send.state".into(), false);
    a.update_peer_acl(b.device_id(), acl).unwrap();
    a.media()
        .refresh_local_states(a.plugin_bus().context())
        .await;
    wait_until(|| {
        rows(&b)
            .first()
            .is_some_and(|p| p.error_code == "permission_denied" && p.title.is_empty())
    })
    .await;
    assert_eq!(rows(&a).len(), 2);
    assert_eq!(
        source.0.lock().unwrap()[0].playback_state(),
        Playback::MediaPlaybackPlaying
    );
}
