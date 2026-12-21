use thiserror::Error;

#[derive(Debug, Error)]
pub enum PluginError {
    #[error("permission denied by PerPeerAcl for plugin '{plugin_id}'")]
    AclDenied { plugin_id: String },

    #[error("unknown plugin id '{0}'")]
    UnknownPlugin(String),

    #[error("plugin '{0}' does not accept bulk data streams")]
    UnsupportedBulkStream(String),

    #[error("peer {0} is not connected")]
    PeerOffline(String),

    #[error("invalid plugin payload: {0}")]
    InvalidPayload(String),

    #[error("security policy rejected request: {0}")]
    SecurityRejected(String),

    #[error("network error: {0}")]
    Net(#[from] prismlink_net::NetError),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("config error: {0}")]
    Config(String),
}
