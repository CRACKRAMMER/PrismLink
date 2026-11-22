use prismlink_net::NetError;
use prismlink_protocol::ProtocolError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum HostError {
    #[error("network error: {0}")]
    Net(#[from] NetError),

    #[error("protocol error: {0}")]
    Protocol(#[from] ProtocolError),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("capture backend error: {0}")]
    Capture(String),

    #[error("encoder backend error: {0}")]
    Encoder(String),

    #[error("input injection error: {0}")]
    Input(String),

    #[error("audio backend error: {0}")]
    Audio(String),

    #[error("clipboard backend error: {0}")]
    Clipboard(String),

    #[error("permission missing on host platform: {0}")]
    PermissionDenied(String),

    #[error("feature unsupported on this host platform: {0}")]
    Unsupported(String),

    #[error("configuration or trust store error: {0}")]
    Config(String),
}
