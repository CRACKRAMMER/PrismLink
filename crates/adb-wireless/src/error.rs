use thiserror::Error;

#[derive(Debug, Error)]
pub enum AdbError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("tls error: {0}")]
    Tls(String),

    #[error("spake25519 cryptographic error: {0}")]
    Spake2(String),

    #[error("rsa key error: {0}")]
    Rsa(String),

    #[error("adb wire protocol error: {0}")]
    Protocol(String),

    #[error("mdns discovery error: {0}")]
    Mdns(String),
}
