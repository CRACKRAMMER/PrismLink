use std::net::SocketAddr;
use std::path::PathBuf;

use clap::Parser;
use prismlink_relay::{DEFAULT_RELAY_PORT, RelayConfig, start_relay_server};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

#[derive(Debug, Parser)]
#[command(
    name = "prismlink-relay",
    about = "PrismLink zero-knowledge rendezvous, STUN hole-punch & encrypted relay server"
)]
struct Args {
    /// TCP & UDP bind address (both protocols share the same port).
    #[arg(long, default_value_t = format!("0.0.0.0:{DEFAULT_RELAY_PORT}"))]
    bind: String,

    /// Optional shared HMAC-SHA256 key (prefer `--relay-key-file` or `PRISMLINK_RELAY_KEY` to avoid `/proc/pid/cmdline` exposure).
    #[arg(long)]
    relay_key: Option<String>,

    /// Path to a file containing the shared HMAC-SHA256 relay key (0600 recommended).
    #[arg(long)]
    relay_key_file: Option<PathBuf>,

    /// Maximum concurrently registered Hosts.
    #[arg(long, default_value_t = 4096)]
    max_hosts: usize,

    /// Maximum concurrent relay tunnels.
    #[arg(long, default_value_t = 512)]
    max_tunnels: usize,
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    let args = Args::parse();
    let bind_addr: SocketAddr = args.bind.parse()?;
    let file_key = match &args.relay_key_file {
        Some(p) => Some(std::fs::read_to_string(p)?),
        None => None,
    };
    if args.relay_key.is_some() {
        warn!(
            "Passing --relay-key on the CLI exposes the shared key in process listings; prefer PRISMLINK_RELAY_KEY or --relay-key-file"
        );
    }
    let relay_key = file_key
        .or(args.relay_key)
        .or_else(|| std::env::var("PRISMLINK_RELAY_KEY").ok())
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    // Register before publishing readiness, including when running as PID 1.
    #[cfg(unix)]
    let (mut interrupt, mut terminate) = {
        use tokio::signal::unix::{SignalKind, signal};
        (
            signal(SignalKind::interrupt())?,
            signal(SignalKind::terminate())?,
        )
    };

    let srv = start_relay_server(RelayConfig {
        bind_addr,
        relay_key,
        max_hosts: args.max_hosts,
        max_tunnels: args.max_tunnels,
    })
    .await?;

    info!(
        tcp = %srv.tcp_addr,
        udp = %srv.udp_addr,
        "prismlink-relay ready; press Ctrl+C to stop"
    );
    #[cfg(unix)]
    tokio::select! {
        _ = interrupt.recv() => {},
        _ = terminate.recv() => {},
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;
    info!("Shutting down prismlink-relay");
    srv.stop();
    Ok(())
}
