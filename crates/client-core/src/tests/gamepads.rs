//! Two native clients share a synthetic host and each uses its first controller.
use super::*;
use prismlink_host_core::{AdminSettingsPatch, GamepadInjector};
use prismlink_media_common::{GamepadHapticsEvent, GamepadKind, GamepadState};

#[derive(Default)]
struct Pads {
    states: Mutex<[Option<GamepadState>; 2]>,
    feedback: Mutex<Vec<GamepadHapticsEvent>>,
}

impl GamepadInjector for Pads {
    fn is_supported(&self) -> bool {
        true
    }
    fn max_slots(&self) -> u8 {
        2
    }
    fn attach(&self, slot: u8, _: GamepadKind) -> Result<(), HostError> {
        let mut states = self.states.lock().unwrap();
        assert!(
            states[slot as usize]
                .replace(GamepadState::default())
                .is_none()
        );
        Ok(())
    }
    fn detach(&self, slot: u8) -> Result<(), HostError> {
        assert_eq!(
            self.states.lock().unwrap()[slot as usize].take(),
            Some(GamepadState::default())
        );
        Ok(())
    }
    fn update_state(&self, slot: u8, state: &GamepadState) -> Result<(), HostError> {
        let mut states = self.states.lock().unwrap();
        *states[slot as usize].as_mut().unwrap() = *state;
        Ok(())
    }
    fn poll_haptics(&self) -> Vec<GamepadHapticsEvent> {
        std::mem::take(&mut *self.feedback.lock().unwrap())
    }
}

impl Pads {
    async fn wait(&self, expected: [Option<u32>; 2]) {
        for _ in 0..300 {
            if self.states.lock().unwrap().map(|p| p.map(|s| s.buttons)) == expected {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("wanted {expected:?}, got {:?}", self.states.lock().unwrap());
    }
}
#[test]
fn native_gamepad_feedback_and_disconnect_follow_the_owner() {
    let tmp_dir = std::env::temp_dir().join(format!(
        "prismlink-pads_test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(pads_test(&tmp_dir));
    drop(runtime); // Join the Host's blocking audit writes before cleanup.
    std::fs::remove_dir_all(tmp_dir).unwrap();
}

async fn pads_test(tmp_dir: &std::path::Path) {
    let cfg = HostConfig {
        host_name: "Gamepad-Host".into(),
        bind_ip: "127.0.0.1".parse().unwrap(),
        tcp_port: 0,
        udp_port: 0,
        require_pin_always: false,
        data_dir: tmp_dir.to_owned(),
        settings_path: Some(tmp_dir.join("host.toml")),
        admin_session_path: Some(tmp_dir.join("admin_session.json")),
        enable_mdns: false,
        enable_webrtc_gateway: false,
        enable_admin_http: false,
        enable_tray: false,
        test_pattern: true,
        issue_pin_on_start: false,
        ..HostConfig::default()
    };
    let recorder = Arc::new(RecordingInputInjector::default());
    let host = HostServer::new(
        cfg,
        PlatformOs::Linux,
        Arc::new(TestPatternPipelineFactory::new(1280, 720, 60)),
        recorder.clone(),
    )
    .unwrap();
    let pads = Arc::new(Pads::default());
    let running = host.with_gamepad(pads.clone()).start().await.unwrap();

    let admin = running.admin_handle();
    admin
        .update_settings(AdminSettingsPatch {
            control_mode: Some("shared".into()),
            max_concurrent_sessions: Some(2),
            ..Default::default()
        })
        .await
        .unwrap();
    let connect = || async {
        let mut opts = ConnectOptions::direct_lan(
            running.tcp_addr,
            running.udp_addr.port(),
            ScenePreset::FpsEsports,
        );
        opts.pairing_pin = Some(running.issue_pin().pin);
        let ConnectOutcome::Connected(session) =
            connect_to_host(&IdentityKeypair::generate(), opts)
                .await
                .unwrap()
        else {
            panic!("pairing failed")
        };
        session
            .video_rx
            .recv_timeout(Duration::from_secs(2))
            .unwrap();
        session.attach_gamepad(0, GamepadKind::Xbox360);
        session
    };
    let a = connect().await;
    pads.wait([Some(0), None]).await;
    let b = connect().await;
    pads.wait([Some(0), Some(0)]).await;
    a.send_gamepad_buttons(0, 1);
    b.send_gamepad_buttons(0, 2);
    pads.wait([Some(1), Some(2)]).await;
    let rumble = GamepadHapticsEvent {
        slot: 1,
        low_freq_motor: 42,
        high_freq_motor: 13,
        left_trigger_motor: 0,
        right_trigger_motor: 0,
    };
    pads.feedback.lock().unwrap().push(rumble);
    assert_eq!(
        b.haptics_rx.recv_timeout(Duration::from_secs(2)).unwrap(),
        GamepadHapticsEvent { slot: 0, ..rumble }
    );
    assert!(a.haptics_rx.try_recv().is_err());
    a.detach_gamepad(0);
    pads.wait([None, Some(2)]).await;
    let patch = |allow| {
        admin
            .patch_session_permissions(
                &b.session_id.to_string(),
                &serde_json::json!({"allow_gamepad":allow}),
            )
            .unwrap()
    };
    patch(false);
    pads.wait([None, None]).await;
    patch(true);
    pads.wait([Some(0), None]).await;
    b.send_gamepad_buttons(0, 4);
    pads.wait([Some(4), None]).await;
    b.disconnect();
    pads.wait([None, None]).await;
    a.disconnect();
    running.shutdown().await;
}
