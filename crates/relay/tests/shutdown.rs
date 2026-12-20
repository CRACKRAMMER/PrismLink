// SPDX-License-Identifier: MPL-2.0
#![cfg(unix)]

use std::process::Stdio;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::time::timeout;

#[tokio::test]
async fn relay_handles_interrupt_and_terminate_as_soon_as_ready() {
    for signal in ["-TERM", "-INT"] {
        timeout(Duration::from_secs(10), async {
            let mut relay = Command::new(env!("CARGO_BIN_EXE_prismlink-relay"))
                .args(["--bind", "127.0.0.1:0"])
                .env("RUST_LOG", "info")
                .env_remove("PRISMLINK_RELAY_KEY")
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let mut lines = BufReader::new(relay.stdout.take().unwrap()).lines();
            loop {
                let line = lines
                    .next_line()
                    .await
                    .unwrap()
                    .expect("relay exited before readiness");
                if line.contains("prismlink-relay ready") {
                    break;
                }
            }
            assert!(
                Command::new("kill")
                    .args([signal, &relay.id().unwrap().to_string()])
                    .status()
                    .await
                    .unwrap()
                    .success()
            );
            let status = relay.wait().await.unwrap();
            assert!(status.success(), "{signal} returned {status}");
            let mut saw_shutdown = false;
            while let Some(line) = lines.next_line().await.unwrap() {
                saw_shutdown |= line.contains("Shutting down prismlink-relay");
            }
            assert!(saw_shutdown, "missing shutdown log for {signal}");
        })
        .await
        .expect("relay startup or shutdown timed out");
    }
}
