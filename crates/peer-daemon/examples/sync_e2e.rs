//! Loopback-only Android emulator companion. No system clipboard, media or desktop access.
use prismlink_peer_daemon::{PeerDaemon, PeerDaemonOptions};
use std::io::{BufRead, Write};

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::args_os().nth(1).expect("fresh fixture directory");
    std::fs::create_dir(&dir)?;
    let mut options = PeerDaemonOptions::for_data_dir(dir.into(), "PrismLink E2E");
    options.bind_addr = "127.0.0.1:0".parse()?;
    options.supports_remote_host = false;
    options.collaboration_enabled_override = Some(true);
    let daemon = PeerDaemon::start(options).await?;
    println!("{}", daemon.listen_addr().port());
    std::io::stdout().flush()?;
    for line in std::io::stdin().lock().lines() {
        let context = daemon.plugin_bus().context();
        let peers = context.list_connected_peers();
        let command = line?;
        match command.as_str() {
            "code" => println!("{}", daemon.issue_pairing_pin()),
            "count" => println!("{}", peers.len()),
            "text" if peers.len() == 1 => {
                daemon
                    .fileshare()
                    .share_url_or_text(
                        context,
                        peers[0].device_id,
                        false,
                        "PrismLink E2E payload",
                        "",
                        false,
                    )
                    .await?;
                println!("sent");
            }
            "revoke" if peers.len() == 1 => {
                daemon.revoke_peer(peers[0].device_id)?;
                println!("revoked");
            }
            "pause" | "resume" => {
                daemon.set_collaboration_enabled(command == "resume")?;
                println!("ok");
            }
            "quit" => break,
            _ => println!("unexpected state"),
        }
        std::io::stdout().flush()?;
    }
    Ok(())
}
