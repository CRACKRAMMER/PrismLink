use std::sync::Arc;
use std::time::Duration;

use prismlink_client_core::{
    ClientError, ClientFileTransferEvent, ConnectOptions, ConnectOutcome, ConnectProgressEvent,
    connect_to_host_with_progress,
};
use prismlink_host_core::{
    AdminSettingsPatch, ApprovalDecision, HostAppConfig, HostConfig, HostError, HostServer,
    InputInjector, SessionPermissions, TestPatternPipelineFactory,
};
use prismlink_media_common::{MouseButton, ScenePreset};
use prismlink_protocol::{IdentityKeypair, proto::PlatformOs};

struct NoopInput;
impl InputInjector for NoopInput {
    fn move_mouse_relative(&self, _dx: f32, _dy: f32) -> Result<(), HostError> {
        Ok(())
    }
    fn move_mouse_absolute(&self, _nx: f32, _ny: f32, _display_id: u32) -> Result<(), HostError> {
        Ok(())
    }
    fn mouse_button(&self, _button: MouseButton, _pressed: bool) -> Result<(), HostError> {
        Ok(())
    }
    fn mouse_scroll(&self, _dx: f32, _dy: f32) -> Result<(), HostError> {
        Ok(())
    }
    fn key_event(&self, _hid_usage: u16, _pressed: bool) -> Result<(), HostError> {
        Ok(())
    }
    fn inject_utf8_text(&self, _text: &str) -> Result<(), HostError> {
        Ok(())
    }
}

fn unique_temp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!(
        "prismlink-{tag}-{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::create_dir_all(&d);
    d
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn approval_denied_emits_pending_approval_progress_and_returns_typed_error() {
    let data_dir = unique_temp_dir("approval-denied");
    let cfg = HostConfig {
        host_name: "ApprovalDenyHost".into(),
        bind_ip: "127.0.0.1".parse().unwrap(),
        tcp_port: 0,
        udp_port: 0,
        enable_mdns: false,
        enable_webrtc_gateway: false,
        enable_admin_http: false,
        issue_pin_on_start: true,
        require_pin_always: true,
        test_pattern: true,
        data_dir: data_dir.clone(),
        ..HostConfig::default()
    };

    let running = HostServer::new(
        cfg,
        PlatformOs::Linux,
        Arc::new(TestPatternPipelineFactory::new(640, 360, 30)),
        Arc::new(NoopInput),
    )
    .expect("construct host")
    .start()
    .await
    .expect("start host");

    let admin = running.admin_handle();
    admin
        .update_settings(AdminSettingsPatch {
            require_session_approval: Some(true),
            skip_approval_for_paired: Some(false),
            ..Default::default()
        })
        .await
        .expect("update_settings");
    let pin = admin.issue_pin().await.pin.expect("pin issued");

    // Spawn background operator task that sees the pending approval and DENIES it
    let admin_bg = admin.clone();
    let operator = tokio::spawn(async move {
        for _ in 0..200 {
            let ov = admin_bg.overview().await;
            if let Some(pending) = ov.pending_approvals.first() {
                let decided = admin_bg.decide_pending_approval(
                    &pending.request_id,
                    ApprovalDecision::Reject("operator declined".into()),
                );
                assert!(decided, "expected decide_pending_approval to succeed");
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("never observed pending approval on Host admin handle");
    });

    let client_kp = IdentityKeypair::generate();
    let mut opts = ConnectOptions::direct_lan(
        running.tcp_addr,
        running.udp_addr.port(),
        ScenePreset::FpsEsports,
    );
    opts.pairing_pin = Some(pin);

    let (ptx, mut prx) = tokio::sync::mpsc::unbounded_channel();
    let outcome = connect_to_host_with_progress(&client_kp, opts, Some(ptx)).await;
    operator.await.unwrap();

    // Must have notified client UI of PendingApproval AND resolved to ClientError::ApprovalDenied
    let prog = prx.try_recv().expect("expected PendingApproval progress");
    assert!(matches!(prog, ConnectProgressEvent::PendingApproval { .. }));
    assert!(
        matches!(outcome, Err(ClientError::ApprovalDenied(_))),
        "expected ClientError::ApprovalDenied"
    );

    running.shutdown().await;
    let _ = std::fs::remove_dir_all(&data_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn view_only_session_blocks_file_upload_and_privacy_mode_and_negotiates_apps() {
    let data_dir = unique_temp_dir("view-only-guard");
    let upload_file = data_dir.join("blocked_upload.bin");
    std::fs::write(&upload_file, b"should-be-rejected-in-view-only").unwrap();

    let cfg = HostConfig {
        host_name: "ViewOnlyGuardHost".into(),
        bind_ip: "127.0.0.1".parse().unwrap(),
        tcp_port: 0,
        udp_port: 0,
        enable_mdns: false,
        enable_webrtc_gateway: false,
        enable_admin_http: false,
        issue_pin_on_start: true,
        require_pin_always: true,
        test_pattern: true,
        data_dir: data_dir.clone(),
        ..HostConfig::default()
    };

    let running = HostServer::new(
        cfg,
        PlatformOs::Linux,
        Arc::new(TestPatternPipelineFactory::new(640, 360, 30)),
        Arc::new(NoopInput),
    )
    .expect("construct host")
    .start()
    .await
    .expect("start host");

    let admin = running.admin_handle();
    admin
        .update_settings(AdminSettingsPatch {
            require_session_approval: Some(true),
            skip_approval_for_paired: Some(false),
            file_transfer_enabled: Some(true),
            apps: Some(vec![HostAppConfig {
                id: "test-sleep".into(),
                name: "Test Sleep App".into(),
                launch_cmd: Some("/bin/true".into()),
                prep_cmd: None,
                undo_cmd: None,
                working_dir: None,
            }]),
            ..Default::default()
        })
        .await
        .expect("update_settings");
    let pin = admin.issue_pin().await.pin.expect("pin issued");

    // Approve in VIEW-ONLY mode!
    let admin_bg = admin.clone();
    let operator = tokio::spawn(async move {
        for _ in 0..200 {
            let ov = admin_bg.overview().await;
            if let Some(pending) = ov.pending_approvals.first() {
                assert!(admin_bg.decide_pending_approval(
                    &pending.request_id,
                    ApprovalDecision::Accept(SessionPermissions {
                        view_only: true,
                        ..SessionPermissions::default()
                    }),
                ));
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("never observed pending approval");
    });

    let client_kp = IdentityKeypair::generate();
    let mut opts = ConnectOptions::direct_lan(
        running.tcp_addr,
        running.udp_addr.port(),
        ScenePreset::FpsEsports,
    );
    opts.pairing_pin = Some(pin);
    opts.app_id = "test-sleep".into();
    opts.quit_app_on_disconnect = true;

    let sess = match connect_to_host_with_progress(&client_kp, opts, None)
        .await
        .expect("view-only connect")
    {
        ConnectOutcome::Connected(s) => s,
        ConnectOutcome::PinRequired { .. } => panic!("expected Connected, got PinRequired"),
    };
    operator.await.unwrap();

    // 1. Negotiated apps must expose configured HostAppConfig
    assert!(
        sess.negotiated.apps.iter().any(|a| a.id == "test-sleep"),
        "expected configured app in NegotiatedSession.apps"
    );

    // 2. Host must push View-Only session permissions
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        sess.session_permissions.read().unwrap().view_only,
        "expected view_only=true permission pushed from Host"
    );

    // 3. Attempting FileOffer in View-Only mode MUST be rejected by Host!
    let tid = sess.send_file(upload_file.clone(), 20);
    let mut rejected = false;
    for _ in 0..40 {
        while let Ok(ev) = sess.file_event_rx.try_recv() {
            if let ClientFileTransferEvent::Failed {
                transfer_id,
                reason,
                ..
            } = ev
                && transfer_id == tid
            {
                assert!(
                    reason.to_ascii_lowercase().contains("view-only")
                        || reason.to_ascii_lowercase().contains("denied")
                        || reason.to_ascii_lowercase().contains("disabled"),
                    "unexpected rejection reason: {reason}"
                );
                rejected = true;
            }
        }
        if rejected {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        rejected,
        "Host MUST reject FileOffer when session is View-Only"
    );

    // 4. Attempting PrivacyMode in View-Only mode MUST NOT engage black screen
    sess.set_privacy_mode(true, false);
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        !sess.privacy_status.read().unwrap().black_screen,
        "PrivacyMode must remain false when session is View-Only"
    );

    sess.disconnect();
    running.shutdown().await;
    let _ = std::fs::remove_dir_all(&data_dir);
}
