//! Linux IPC integration. A separate process isolates the runtime directory from
//! the developer's daemon and avoids changing process-wide environment in tests.
#![cfg(target_os = "linux")]

use prismlink_host_core::{
    ClipboardBackend,
    daemon_clipboard::{DaemonClipboardTracker, DaemonIpcClipboardBridge},
};
use prismlink_peer_daemon::{
    DaemonConfig, DaemonIpcClient, DaemonIpcEvent, DaemonIpcRequest, DaemonIpcResponse, PeerDaemon,
    PeerDaemonOptions,
};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::time::{sleep, timeout};

#[test]
fn clipboard_bridge_rechecks_policy_after_hot_reload() {
    if let Some(dir) = std::env::var_os("PRISMLINK_TEST_DIR") {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(3)
            .enable_all()
            .build()
            .unwrap()
            .block_on(isolated_bridge_roundtrip(dir.into()));
        return;
    }
    let dir = std::env::temp_dir().join(format!(
        "prismlink-clipboard-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir(&dir).unwrap();
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "clipboard_bridge_rechecks_policy_after_hot_reload",
            "--nocapture",
        ])
        .env("XDG_RUNTIME_DIR", &dir)
        .env("PRISMLINK_TEST_DIR", &dir)
        .env("HOME", &dir)
        .env("XDG_CONFIG_HOME", &dir)
        .env("XDG_CACHE_HOME", &dir)
        .status();
    std::fs::remove_dir_all(&dir).unwrap();
    assert!(status.unwrap().success());
}

async fn isolated_bridge_roundtrip(dir: PathBuf) {
    assert_eq!(
        std::env::var_os("XDG_RUNTIME_DIR").unwrap(),
        dir.as_os_str()
    );
    let ipc = dir.join("prismlink-daemon.sock");
    let cfg = dir.join("daemon.toml");
    let mut conf = DaemonConfig {
        device_name: "bridge-test".into(),
        discovery_mdns: false,
        discovery_tailscale: false,
        file_save_dir: dir.join("files").to_string_lossy().to_string(),
        ..Default::default()
    };
    conf.save_to_path(&cfg).unwrap();
    let mut opts = PeerDaemonOptions::for_data_dir(dir.join("peer"), "bridge-test");
    opts.config_path = Some(cfg.clone());
    opts.bind_addr = "127.0.0.1:0".parse().unwrap();
    opts.discovery_mdns = false;
    opts.discovery_tailscale = false;
    opts.collaboration_enabled_override = Some(true);
    let sink = Arc::new(CountingClipboard::default());
    opts.clipboard_applier = Some(sink.clone());
    let (daemon, _handle) = PeerDaemon::start_with_ipc(opts, ipc.clone()).await.unwrap();
    let c = DaemonIpcClient::new(ipc);
    let tracker = DaemonClipboardTracker::spawn();
    let bridge = DaemonIpcClipboardBridge::new(tracker.clone(), None);
    let mut rx = bridge.subscribe_local_changes();
    let second = DaemonIpcClipboardBridge::new(tracker.clone(), None);
    let mut other = second.subscribe_local_changes();
    timeout(Duration::from_secs(5), async {
        while !tracker.is_daemon_online() {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    let read = DaemonIpcRequest::PluginAction {
        plugin_id: "core.clipboard".into(),
        action: "read_current".into(),
        params: serde_json::json!({}),
    };
    for n in [16, 9 * 1024 * 1024] {
        let text = "X".repeat(n);
        daemon
            .clipboard()
            .broadcast_local_text(daemon.plugin_bus().context(), &text, &Default::default())
            .await
            .unwrap();
        daemon.emit_ipc_event(DaemonIpcEvent::ClipboardChanged);
        let next = async |rx: &mut tokio::sync::broadcast::Receiver<
            prismlink_media_common::ClipboardOfferMeta,
        >| {
            timeout(Duration::from_secs(10), async {
                loop {
                    let offer = rx.recv().await.unwrap();
                    if offer.formats[0].byte_len == n as u64 {
                        break offer;
                    }
                }
            })
            .await
            .unwrap()
        };
        let (offer, other_offer) = tokio::join!(next(&mut rx), next(&mut other));
        assert_eq!(offer.sha256_hash, other_offer.sha256_hash);
        assert_eq!(
            offer.sha256_hash,
            prismlink_media_common::sha256_bytes(text.as_bytes())
        );
        assert!(!dir.join("clipboard-bridge-staging").exists());
        let mime = &offer.formats[0].mime_type;
        let before = bridge.read_offered_mime(&offer, mime).await.unwrap();
        assert!(before.as_ref() == text.as_bytes());
        if n == 16 {
            let mut aliases = offer.clone();
            aliases
                .formats
                .push(prismlink_media_common::ClipboardFormatMeta {
                    mime_type: "text/plain".into(),
                    byte_len: n as u64,
                });
            assert_eq!(
                bridge
                    .read_offered_mime(&aliases, "UTF8_STRING")
                    .await
                    .unwrap(),
                before
            );
            assert!(
                bridge
                    .read_offered_mime(&aliases, "image/png")
                    .await
                    .is_err()
            );
            daemon
                .clipboard()
                .broadcast_local_text(
                    daemon.plugin_bus().context(),
                    "different copy!!",
                    &Default::default(),
                )
                .await
                .unwrap();
            assert!(
                bridge
                    .read_offered_mime(&aliases, "text/plain")
                    .await
                    .is_err()
            );
        }
        let staging = dir.join("clipboard-bridge-staging");
        if staging.exists() {
            assert_eq!(std::fs::read_dir(staging).unwrap().count(), 0);
        }
        let fetch = Arc::new(DelayedFetch::default());
        let in_flight = {
            let bridge = bridge.clone();
            let fetch = fetch.clone();
            let offer = offer.clone();
            tokio::spawn(async move { bridge.advertise_remote_offer(offer, fetch).await })
        };
        timeout(Duration::from_secs(3), fetch.started.notified())
            .await
            .unwrap();
        conf.clipboard_enabled = false;
        conf.save_to_path(&cfg).unwrap();
        daemon.reload_config().unwrap();
        assert!(
            matches!(c.call(&read).await.unwrap(),DaemonIpcResponse::Ok{data} if data.is_null())
        );
        assert!(tracker.is_daemon_online());
        assert!(
            bridge.read_local_mime(mime).await.is_err(),
            "cached offer survived disabled clipboard ({n} bytes)"
        );
        conf.clipboard_enabled = true;
        conf.save_to_path(&cfg).unwrap();
        daemon.reload_config().unwrap();
        // Even if the tracker only sees the final enabled state, the previous request is stale.
        fetch.resume.notify_one();
        assert!(
            timeout(Duration::from_secs(3), in_flight)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
        assert_eq!(sink.0.load(Ordering::SeqCst), 0);
    }
}

#[derive(Default)]
struct CountingClipboard(AtomicUsize);

#[async_trait::async_trait]
impl prismlink_plugin_core::OsClipboardApplier for CountingClipboard {
    async fn apply_text(&self, _: &str) -> Result<(), String> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn apply_image_png(&self, _: &[u8]) -> Result<(), String> {
        unreachable!()
    }
}

#[derive(Default)]
struct DelayedFetch {
    started: tokio::sync::Notify,
    resume: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl prismlink_host_core::ClipboardLazyFetcher for DelayedFetch {
    async fn fetch_mime(
        &self,
        _: u64,
        _: &str,
    ) -> Result<bytes::Bytes, prismlink_host_core::HostError> {
        self.started.notify_one();
        self.resume.notified().await;
        Ok(bytes::Bytes::from_static(b"delayed"))
    }
}
