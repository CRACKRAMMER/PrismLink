use super::*;
use ClientFileTransferEvent as Event;
use prismlink_host_core::PersistedHostSettings;
use std::fs;

fn next(session: &ActiveClientSession) -> Event {
    session
        .file_event_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("missing transfer event")
}

fn terminal(session: &ActiveClientSession, id: u64) -> Event {
    loop {
        match next(session) {
            Event::Started { transfer_id, .. } | Event::Progress { transfer_id, .. } => {
                assert_eq!(id, transfer_id)
            }
            ev @ (Event::Failed { transfer_id, .. } | Event::Completed { transfer_id, .. }) => {
                assert_eq!(id, transfer_id);
                return ev;
            }
            ev => panic!("unexpected event: {ev:?}"),
        }
    }
}

#[test]
fn file_lifecycle_over_loopback() {
    run_transfer_case(Case::Lifecycle);
}

enum Case {
    Lifecycle,
    Disabled,
    HostRevocation,
    AdminDenied,
    Multiple,
    Suspend,
}

#[test]
fn file_permissions_client_disabled() {
    run_transfer_case(Case::Disabled);
}

#[test]
fn file_permissions_revoke_pending_and_restore() {
    run_transfer_case(Case::HostRevocation);
}

#[test]
fn file_permissions_admin_rejects_disabled_recipient() {
    run_transfer_case(Case::AdminDenied);
}

#[test]
fn file_permissions_require_explicit_recipient_for_multiple_sessions() {
    run_transfer_case(Case::Multiple);
}

#[test]
fn file_permissions_local_view_only_interrupts_queue_and_download() {
    run_transfer_case(Case::Suspend);
}

fn run_transfer_case(case: Case) {
    let tmp = std::env::temp_dir().join(format!(
        "prismlink-transfers-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    // Audit snapshots run on the blocking pool after the host shuts down.
    // Dropping the runtime joins those writers before removing their directory.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(exercise_transfers(&tmp, case));
    drop(runtime);
    fs::remove_dir_all(tmp).unwrap();
}

async fn exercise_transfers(tmp: &std::path::Path, case: Case) {
    let host_dir = tmp.join("host");
    let client_dir = tmp.join("client");
    fs::create_dir_all(&host_dir).unwrap();
    fs::create_dir_all(&client_dir).unwrap();
    let settings = tmp.join("host.toml");
    PersistedHostSettings {
        file_save_dir: host_dir.to_string_lossy().into_owned(),
        file_browser_enabled: true,
        file_browser_root: Some(host_dir.to_string_lossy().into_owned()),
        file_rate_limit_mbps: 5,
        ..Default::default()
    }
    .save_atomic(&settings)
    .unwrap();
    let cfg = HostConfig {
        host_name: "TransferTest".into(),
        bind_ip: "127.0.0.1".parse().unwrap(),
        tcp_port: 0,
        udp_port: 0,
        require_pin_always: false,
        data_dir: tmp.to_owned(),
        admin_session_path: Some(tmp.join("admin_session.json")),
        enable_mdns: false,
        enable_webrtc_gateway: false,
        enable_admin_http: false,
        enable_tray: false,
        settings_path: Some(settings),
        test_pattern: true,
        issue_pin_on_start: false,
        ..HostConfig::default()
    };
    let host = HostServer::new(
        cfg,
        PlatformOs::Linux,
        Arc::new(TestPatternPipelineFactory::new(320, 180, 15)),
        Arc::new(RecordingInputInjector::default()),
    )
    .unwrap();
    let running = host.start().await.unwrap();
    let mut opts = ConnectOptions::direct_lan(
        running.tcp_addr,
        running.udp_addr.port(),
        ScenePreset::FpsEsports,
    );
    opts.pairing_pin = Some(running.issue_pin().pin);
    opts.file_save_dir = client_dir.clone();
    opts.file_transfer_enabled = !matches!(case, Case::Disabled);
    let ConnectOutcome::Connected(session) = connect_to_host(&IdentityKeypair::generate(), opts)
        .await
        .unwrap()
    else {
        panic!("pairing failed")
    };
    let src = tmp.join("sample.bin");
    let data = vec![42u8; 4 * 1024 * 1024];
    fs::write(&src, &data).unwrap();
    let admin = running.admin_handle();
    let sid = session.session_id.to_string();
    if !matches!(case, Case::Lifecycle) {
        let mut perms = prismlink_host_core::SessionPermissions::default();
        match case {
            Case::Multiple => {
                let mut other = ConnectOptions::direct_lan(
                    running.tcp_addr,
                    running.udp_addr.port(),
                    ScenePreset::FpsEsports,
                );
                other.pairing_pin = Some(running.issue_pin().pin);
                other.file_save_dir = tmp.join("other");
                let ConnectOutcome::Connected(observer) =
                    connect_to_host(&IdentityKeypair::generate(), other)
                        .await
                        .unwrap()
                else {
                    panic!("second client could not connect");
                };
                let observer_id = observer.session_id.to_string();
                assert!(
                    admin
                        .send_file_to_active_session(src.clone(), None)
                        .await
                        .is_err()
                );
                assert!(
                    admin
                        .send_file_to_active_session(src.clone(), Some(&observer_id))
                        .await
                        .is_err()
                );
                let (target, _) = admin
                    .send_file_to_active_session(src.clone(), Some(&sid))
                    .await
                    .unwrap();
                assert_eq!(target, sid);
                assert!(matches!(next(&session), Event::PendingOffer { .. }));
                assert!(observer.file_event_rx.is_empty());
                observer.disconnect();
            }
            Case::Suspend => {
                let mut pending: Vec<_> = (0..6)
                    .map(|i| {
                        let path = tmp.join(format!("upload-{i}.bin"));
                        fs::write(&path, &data).unwrap();
                        session.send_file(path, 5)
                    })
                    .collect();
                let mut started = std::collections::HashSet::new();
                while started.len() < 4 {
                    match next(&session) {
                        Event::Progress { transfer_id, .. } => {
                            started.insert(transfer_id);
                        }
                        Event::Started { .. } => {}
                        ev => panic!("unexpected upload event {ev:?}"),
                    }
                }
                session.set_file_transfer_enabled(false);
                while !pending.is_empty() {
                    match next(&session) {
                        Event::Progress { .. } => {}
                        Event::Failed { transfer_id, .. } => {
                            pending.swap_remove(
                                pending
                                    .iter()
                                    .position(|i| *i == transfer_id)
                                    .expect("duplicate terminal event"),
                            );
                        }
                        ev => panic!("unexpected event on suspension {ev:?}"),
                    }
                }
                let deadline = Instant::now() + Duration::from_secs(2);
                while fs::read_dir(&host_dir).unwrap().next().is_some() {
                    assert!(
                        Instant::now() < deadline,
                        "host upload fragments left behind"
                    );
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                assert_browser_blocked(&session, &host_dir);
                session.set_file_transfer_enabled(true);
                admin
                    .send_file_to_active_session(src.clone(), Some(&sid))
                    .await
                    .unwrap();
                let Event::PendingOffer { transfer_id, .. } = next(&session) else {
                    panic!("expected prompt")
                };
                session.respond_incoming_file_offer(transfer_id, true);
                assert!(matches!(next(&session), Event::Started { .. }));
                assert!(matches!(next(&session), Event::Progress { .. }));
                session.set_file_transfer_enabled(false);
                assert!(matches!(
                    terminal(&session, transfer_id),
                    Event::Failed { .. }
                ));
                assert_eq!(fs::read_dir(&client_dir).unwrap().count(), 0);
                session.set_file_transfer_enabled(true);
                let retry = session.send_file(src.clone(), 50);
                assert!(matches!(terminal(&session, retry), Event::Completed { .. }));
                assert_eq!(fs::read_dir(&host_dir).unwrap().count(), 1);
                assert!(fs::read(host_dir.join("sample.bin")).unwrap() == data);
            }
            Case::Disabled => {
                let id = session.send_file(src.clone(), 5);
                let event = next(&session);
                assert!(
                    matches!(&event, Event::Failed { transfer_id, .. } if id == *transfer_id),
                    "{event:?}"
                );
                assert_eq!(fs::read_dir(&host_dir).unwrap().count(), 0);
                assert_browser_blocked(&session, &host_dir);
            }
            Case::AdminDenied => {
                perms.allow_file_transfer = false;
                assert!(admin.update_session_permissions(&sid, perms));
                let result = admin
                    .send_file_to_active_session(src.clone(), Some(&sid))
                    .await;
                assert!(result.is_err(), "disabled recipient reported as queued");
            }
            Case::HostRevocation => {
                admin
                    .send_file_to_active_session(src.clone(), Some(&sid))
                    .await
                    .unwrap();
                let Event::PendingOffer { transfer_id, .. } = next(&session) else {
                    panic!("expected prompt")
                };
                perms.allow_file_transfer = false;
                assert!(admin.update_session_permissions(&sid, perms));
                let event = session
                    .file_event_rx
                    .recv_timeout(Duration::from_secs(2))
                    .expect("revoking permission must dismiss pending prompt");
                assert!(
                    matches!(event, Event::Failed { transfer_id: id, .. } if transfer_id == id)
                );
                session.respond_incoming_file_offer(transfer_id, true);
                assert_browser_blocked(&session, &host_dir);
                perms.allow_file_transfer = true;
                perms.allow_keyboard_mouse = false;
                assert!(admin.update_session_permissions(&sid, perms));
                let deadline = Instant::now() + Duration::from_secs(2);
                while session
                    .session_permissions
                    .read()
                    .unwrap()
                    .allow_keyboard_mouse
                {
                    assert!(Instant::now() < deadline);
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                let id = session.send_file(src.clone(), 50);
                assert!(matches!(terminal(&session, id), Event::Completed { .. }));
                assert!(fs::read(host_dir.join("sample.bin")).unwrap() == data);
                assert_eq!(fs::read_dir(&client_dir).unwrap().count(), 0);
            }
            Case::Lifecycle => unreachable!(),
        }
        session.disconnect();
        running.shutdown().await;
        return;
    }
    let id = session.send_file(src.clone(), 5);
    assert!(matches!(next(&session), Event::Started { transfer_id, .. } if id == transfer_id));
    assert!(matches!(next(&session), Event::Progress { .. }));
    session.cancel_file_transfer(id);
    session.cancel_file_transfer(id);
    assert!(
        matches!(terminal(&session, id), Event::Failed { reason, .. } if reason.contains("cancel"))
    );
    // Retry immediately. Deliberately let 170+ progress events queue without polling.
    let retry = session.send_file(src.clone(), 5);
    let deadline = Instant::now() + Duration::from_secs(10);
    let dest = host_dir.join("sample.bin");
    while !dest.exists() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(fs::read(&dest).unwrap().len(), data.len());
    assert!(matches!(terminal(&session, retry), Event::Completed { .. }));
    assert_eq!(fs::read_dir(&host_dir).unwrap().count(), 1);
    assert!(fs::read(&dest).unwrap() == data);

    let offer = || async {
        running
            .admin_handle()
            .send_file_to_active_session(src.clone(), None)
            .await
            .unwrap();
        let Event::PendingOffer { transfer_id, .. } = next(&session) else {
            panic!("missing prompt")
        };
        transfer_id
    };
    let id = offer().await;
    session.respond_incoming_file_offer(id, false);
    assert!(
        matches!(terminal(&session, id), Event::Failed { reason, .. } if reason.contains("declined"))
    );
    let id = offer().await;
    session.respond_incoming_file_offer(id, true);
    assert!(matches!(next(&session), Event::Started { .. }));
    assert!(matches!(next(&session), Event::Progress { .. }));
    session.cancel_file_transfer(id);
    assert!(
        matches!(terminal(&session, id), Event::Failed { reason, .. } if reason.contains("cancel"))
    );
    assert_eq!(fs::read_dir(&client_dir).unwrap().count(), 0);
    let id = offer().await;
    fs::remove_file(&src).unwrap();
    session.respond_incoming_file_offer(id, true);
    assert!(
        matches!(terminal(&session, id), Event::Failed { direction, .. } if direction == "download")
    );
    assert_eq!(fs::read_dir(&client_dir).unwrap().count(), 0);
    fs::write(&src, &data).unwrap();
    session.set_file_save_dir(src.clone()); // a regular file cannot be a save directory
    let id = offer().await;
    session.respond_incoming_file_offer(id, true);
    assert!(matches!(terminal(&session, id), Event::Failed { .. }));
    session.set_file_save_dir(client_dir.clone());
    // Same-sized edit after offer must fail the digest check, not publish the file.
    let id = offer().await;
    fs::write(&src, vec![11u8; data.len()]).unwrap();
    session.respond_incoming_file_offer(id, true);
    assert!(
        matches!(terminal(&session, id), Event::Failed { reason, .. } if reason.contains("SHA-256"))
    );
    assert_eq!(fs::read_dir(&client_dir).unwrap().count(), 0);
    fs::write(&src, &data).unwrap();
    // Leave a real prompt open past the host deadline. A late click cannot start a receiver.
    let expired = offer().await;
    let event = session
        .file_event_rx
        .recv_timeout(Duration::from_secs(19))
        .unwrap();
    assert!(matches!(event, Event::Failed { transfer_id, reason, .. }
        if transfer_id == expired && reason == "file offer expired"));
    session.respond_incoming_file_offer(expired, true);
    let id = offer().await;
    session.respond_incoming_file_offer(id, true);
    assert!(
        matches!(terminal(&session, id), Event::Completed { direction, .. } if direction == "download")
    );
    assert!(fs::read(client_dir.join("sample.bin")).unwrap() == data);
    // Folder uploads can exceed the host concurrency limit; queue them instead of rejecting.
    let batch = tmp.join("batch");
    fs::create_dir(&batch).unwrap();
    for i in 0..12 {
        fs::write(batch.join(format!("item-{i}")), vec![i as u8; i * 2048]).unwrap();
    }
    let mut pending = session.send_folder_recursive(batch, "", 5).unwrap();
    assert_eq!(pending.len(), 12);
    while !pending.is_empty() {
        match next(&session) {
            Event::Completed {
                transfer_id,
                saved_path,
                ..
            } => {
                assert!(std::path::Path::new(&saved_path).is_file());
                let index = pending.iter().position(|id| *id == transfer_id).unwrap();
                pending.swap_remove(index);
            }
            Event::Started { .. } | Event::Progress { .. } => {}
            other => panic!("unexpected folder event {other:?}"),
        }
    }
    // Reverse the direction and accept overlapping prompts in a single batch.
    let request = session.download_remote_path("batch");
    let response = session
        .file_browser_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    assert_eq!(response.request_id, request);
    assert!(response.ok, "{}", response.error);
    let mut completed = 0;
    while completed < 12 {
        match next(&session) {
            Event::PendingOffer { transfer_id, .. } => {
                session.respond_incoming_file_offer(transfer_id, true)
            }
            Event::Completed { .. } => completed += 1,
            Event::Started { .. } | Event::Progress { .. } => {}
            other => panic!("unexpected download event {other:?}"),
        }
    }
    for i in 0..12 {
        assert_eq!(
            fs::read(client_dir.join(format!("batch/item-{i}"))).unwrap(),
            vec![i as u8; i * 2048]
        );
    }
    let extra = host_dir.join("large");
    fs::create_dir(&extra).unwrap();
    assert!(session.send_folder_recursive(extra.clone(), "", 5).is_err());
    for i in 0..512 {
        fs::write(extra.join(i.to_string()), []).unwrap();
    }
    let svc = prismlink_host_core::FileBrowserService::from_settings(
        None,
        &host_dir.to_string_lossy(),
        false,
    );
    assert_eq!(svc.resolve_download_items("large").unwrap().len(), 512);
    fs::write(extra.join("last"), []).unwrap();
    let error = session.send_folder_recursive(extra, "", 5).unwrap_err();
    assert!(error.to_string().contains("512"));
    session.download_remote_path("large");
    let response = session
        .file_browser_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    assert!(!response.ok && response.error.contains("512"));
    assert!(session.file_event_rx.is_empty());
    session.disconnect();
    running.shutdown().await;
}

fn assert_browser_blocked(session: &ActiveClientSession, host_dir: &std::path::Path) {
    let id = session.remote_mkdir("blocked");
    let reply = session
        .file_browser_rx
        .recv_timeout(Duration::from_secs(2))
        .unwrap();
    assert_eq!(id, reply.request_id);
    assert!(!reply.ok && !reply.error.is_empty());
    assert!(!host_dir.join("blocked").exists());
}
