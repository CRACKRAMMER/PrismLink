use super::*;
use std::time::Duration;
use tokio::time::{sleep, timeout};

async fn wait_until(mut ready: impl FnMut() -> bool) {
    timeout(Duration::from_secs(10), async {
        while !ready() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("condition never became true");
}

#[tokio::test]
async fn selective_revocation_cancels_offers_and_streams_without_losing_pairing() {
    let root = std::env::temp_dir().join(format!("pl-consent-{}", rand::random::<u64>()));
    let mut opts = PeerDaemonOptions::for_data_dir(root.join("r"), "R");
    opts.bind_addr = "127.0.0.1:0".parse().unwrap();
    opts.file_rate_limit_mbps = 1;
    let r = PeerDaemon::start(opts).await.unwrap();
    let mut opts = PeerDaemonOptions::for_data_dir(root.join("s"), "S");
    opts.bind_addr = "127.0.0.1:0".parse().unwrap();
    let s = PeerDaemon::start(opts).await.unwrap();
    let sid = s.device_id();
    let rid = r.device_id();
    s.connect_to_peer(r.listen_addr(), None, Some(r.issue_pairing_pin()), false)
        .await
        .unwrap();
    let path = root.join("sample.bin");
    let dest = root.join("r/received_files");
    std::fs::write(&path, vec![1u8; 2 * 1024 * 1024]).unwrap();
    let offer = || {
        let sender = s.clone();
        let path = path.clone();
        tokio::spawn(async move {
            sender
                .fileshare()
                .send_file_to_peer(sender.plugin_bus().context(), rid, &path, None, 0, 1)
                .await
        })
    };
    for decline in [true, false] {
        let tx = offer();
        wait_until(|| !r.pending_files().is_empty()).await;
        assert_eq!(r.core.bulk_tokens.pending_count(), 0);
        assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 0);
        let handle = r.pending_files()[0].transfer_id.parse().unwrap();
        assert!(r.resolve_file(rid, handle, true).is_err());
        if decline {
            r.resolve_file(sid, handle, false).unwrap();
        } else {
            let mut acl = PerPeerAcl::default();
            acl.rules.insert("block.files".into(), true);
            r.update_peer_acl(sid, acl).unwrap();
        }
        assert!(r.resolve_file(sid, handle, true).is_err());
        assert!(
            timeout(Duration::from_secs(3), tx)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
        assert_eq!(r.core.bulk_tokens.pending_count(), 0);
    }
    r.update_peer_acl(sid, PerPeerAcl::default()).unwrap();
    let tx = offer();
    wait_until(|| !r.pending_files().is_empty()).await;
    let handle = r.pending_files()[0].transfer_id.parse().unwrap();
    r.resolve_file(sid, handle, true).unwrap();
    wait_until(|| {
        std::fs::read_dir(&dest)
            .unwrap()
            .flatten()
            .any(|entry| std::fs::metadata(entry.path()).is_ok_and(|m| m.len() > 0))
    })
    .await;
    let mut acl = PerPeerAcl::default();
    acl.rules.insert("files.receive.file".into(), false);
    r.update_peer_acl(sid, acl).unwrap();
    assert!(
        timeout(Duration::from_secs(5), tx)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    assert!(!dest.join("sample.bin").exists());
    assert!(s.connections().is_connected(&rid));
    assert!(r.connections().is_connected(&sid));
    r.set_collaboration_enabled(false).unwrap();
    wait_until(|| !s.connections().is_connected(&rid)).await;
    assert!(r.trust_store().read().unwrap().get(&sid).is_some());
    r.set_collaboration_enabled(true).unwrap();
    wait_until(|| s.connections().is_connected(&rid) && r.connections().is_connected(&sid)).await;
    assert!(
        timeout(Duration::from_secs(4), offer())
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    assert!(r.pending_files().is_empty());
    assert!(
        r.plugin_bus()
            .context()
            .require(sid, "files.send.file")
            .is_ok()
    );
    r.revoke_peer(sid).unwrap();
    wait_until(|| !s.connections().is_connected(&rid)).await;
    assert!(
        s.connect_to_peer(r.listen_addr(), Some(rid), None, false)
            .await
            .is_err()
    );
    drop(r);
    drop(s);
    let _ = std::fs::remove_dir_all(root);
}

#[tokio::test]
async fn private_notifications_and_receiver_limits_are_enforced_on_the_wire() {
    use prismlink_plugin_core::notification::build_notification_sync_msg;
    use std::fs;
    let root = std::env::temp_dir().join(format!("pl-options-{}", rand::random::<u64>()));
    let mut nodes = Vec::new();
    for dir in ["a", "b"] {
        let mut opts = PeerDaemonOptions::for_data_dir(root.join(dir), dir);
        opts.bind_addr = "127.0.0.1:0".parse().unwrap();
        nodes.push(PeerDaemon::start(opts).await.unwrap());
    }
    let (a, b) = (&nodes[0], &nodes[1]);
    a.connect_to_peer(b.listen_addr(), None, Some(b.issue_pairing_pin()), false)
        .await
        .unwrap();
    let mut outgoing = PerPeerAcl {
        allow_notifications: true,
        ..Default::default()
    };
    outgoing
        .rules
        .insert("notifications.hide_body".into(), true);
    outgoing
        .rules
        .insert("notifications.block.private.app".into(), true);
    a.update_peer_acl(b.device_id(), outgoing).unwrap();
    let mut incoming = PerPeerAcl {
        allow_notifications: true,
        ..Default::default()
    };
    for key in [
        "files.folder.Inbox",
        "files.reject_duplicate",
        "files.limit_mb.1",
    ] {
        incoming.rules.insert(key.into(), true);
    }
    b.update_peer_acl(a.device_id(), incoming).unwrap();
    for (package, expected) in [("private.app", 0), ("allowed.app", 1)] {
        let msg = build_notification_sync_msg(
            package.into(),
            package.into(),
            "Sample".into(),
            "Title".into(),
            "Private text".into(),
            1,
            None,
            vec![],
            false,
        );
        assert_eq!(
            a.notification()
                .broadcast_notification(a.plugin_bus().context(), &msg)
                .await,
            expected
        );
    }
    wait_until(|| !b.notification().list_notifications().is_empty()).await;
    let received = b.notification().list_notifications();
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].package_name, "allowed.app");
    assert!(received[0].body.is_empty());

    let path = root.join("same.bin");
    let dest = root.join("b/received_files/Inbox/same.bin");
    let send = || {
        a.fileshare()
            .send_file_to_peer(a.plugin_bus().context(), b.device_id(), &path, None, 0, 1)
    };
    fs::write(&path, vec![0u8; 1024 * 1024 + 1]).unwrap();
    assert!(
        timeout(Duration::from_secs(3), send())
            .await
            .unwrap()
            .is_err()
    );
    assert!(b.pending_files().is_empty());
    for (payload, accepted) in [("first", true), ("second", false)] {
        fs::write(&path, payload).unwrap();
        let accept = async {
            wait_until(|| !b.pending_files().is_empty()).await;
            let h = b.pending_files()[0].transfer_id.parse().unwrap();
            b.resolve_file(a.device_id(), h, true).unwrap();
        };
        let (result, ()) = timeout(Duration::from_secs(5), async {
            tokio::join!(send(), accept)
        })
        .await
        .unwrap();
        assert_eq!(result.is_ok(), accepted);
        wait_until(|| dest.exists()).await;
        assert_eq!(fs::read_to_string(&dest).unwrap(), "first");
    }
    drop(nodes);
    let _ = fs::remove_dir_all(root);
}
