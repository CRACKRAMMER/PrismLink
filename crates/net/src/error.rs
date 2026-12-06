use std::io;

use prismlink_protocol::ProtocolError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum NetError {
    #[error("io error: {0}")]
    Io(#[from] io::Error),

    #[error("protocol error: {0}")]
    Protocol(#[from] ProtocolError),

    #[error("tls configuration or handshake error: {0}")]
    Tls(String),

    #[error("certificate identity error: {0}")]
    Certificate(String),

    #[error("tailscale localapi error: {0}")]
    TailscaleApi(String),

    #[error("mdns discovery error: {0}")]
    Mdns(String),

    #[error("invalid network configuration: {0}")]
    InvalidConfig(String),

    #[error("probe failed: no reachable endpoints")]
    NoReachableEndpoint,

    #[error("transport closed")]
    Closed,
}
