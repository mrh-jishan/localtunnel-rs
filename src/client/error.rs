use std::path::PathBuf;

/// Everything that can go wrong while opening or running a tunnel.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("invalid tunnel server URL `{0}` (expected something like https://localtunnel.me)")]
    InvalidHost(String),

    #[error("tunnel server rejected the request ({status}): {message}")]
    Rejected { status: u16, message: String },

    #[error("could not create HTTP client: {0}")]
    HttpClient(#[from] reqwest::Error),

    /// The tunnel server no longer accepts connections for this tunnel.
    #[error("connection refused: {0} (check your firewall settings)")]
    ConnectionRefused(String),

    #[error("could not read {}: {message}", path.display())]
    Pem { path: PathBuf, message: String },

    #[error("local_cert and local_key must be given together")]
    IncompleteClientCert,

    #[error("invalid local host name `{0}`")]
    InvalidLocalHost(String),

    #[error("TLS configuration error: {0}")]
    Tls(#[from] tokio_rustls::rustls::Error),
}
