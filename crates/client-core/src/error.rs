use prismlink_net::NetError;
use prismlink_protocol::ProtocolError;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("network error: {0}")]
    Net(#[from] NetError),

    #[error("protocol error: {0}")]
    Protocol(#[from] ProtocolError),

    #[error("authentication rejected: {0}")]
    AuthRejected(String),

    #[error("host operator denied connection approval: {0}")]
    ApprovalDenied(String),

    #[error("host requires 6-digit pairing PIN")]
    PinRequired,

    #[error("session not connected")]
    NotConnected,

    #[error("{0}")]
    FileTransfer(String),

    #[error("configuration error: {0}")]
    Config(String),
}
