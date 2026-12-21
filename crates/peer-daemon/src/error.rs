use thiserror::Error;

#[derive(Debug, Error)]
pub enum DaemonError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("network error: {0}")]
    Net(#[from] prismlink_net::NetError),

    #[error("protocol error: {0}")]
    Protocol(#[from] prismlink_protocol::ProtocolError),

    #[error("plugin error: {0}")]
    Plugin(#[from] prismlink_plugin_core::PluginError),

    #[error("authentication failed: {0}")]
    Auth(String),

    #[error("media session error: {0}")]
    Media(String),

    #[error("ipc error: {0}")]
    Ipc(String),
}
