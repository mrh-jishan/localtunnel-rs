use std::path::PathBuf;

use super::{Error, Tunnel};

/// Tunnel server used when none is given.
pub const DEFAULT_HOST: &str = "https://localtunnel.me";

/// Configuration for a tunnel. Build with [`Options::new`], then [`open`](Options::open) it.
#[derive(Debug, Clone)]
pub struct Options {
    pub(crate) port: u16,
    pub(crate) host: String,
    pub(crate) subdomain: Option<String>,
    pub(crate) local_host: Option<String>,
    pub(crate) local_https: bool,
    pub(crate) local_cert: Option<PathBuf>,
    pub(crate) local_key: Option<PathBuf>,
    pub(crate) local_ca: Option<PathBuf>,
    pub(crate) allow_invalid_cert: bool,
}

impl Options {
    /// Expose the server listening on local `port`.
    pub fn new(port: u16) -> Self {
        Self {
            port,
            host: DEFAULT_HOST.to_owned(),
            subdomain: None,
            local_host: None,
            local_https: false,
            local_cert: None,
            local_key: None,
            local_ca: None,
            allow_invalid_cert: false,
        }
    }

    /// URL of the upstream tunnel server.
    pub fn host(mut self, url: impl Into<String>) -> Self {
        self.host = url.into();
        self
    }

    /// Request a specific subdomain. The server may assign another one if it is taken.
    pub fn subdomain(mut self, name: impl Into<String>) -> Self {
        self.subdomain = Some(name.into());
        self
    }

    /// Proxy to this host instead of `localhost`, and rewrite the `Host` header to it.
    pub fn local_host(mut self, host: impl Into<String>) -> Self {
        self.local_host = Some(host.into());
        self
    }

    /// Connect to the local server over TLS.
    pub fn local_https(mut self, enabled: bool) -> Self {
        self.local_https = enabled;
        self
    }

    /// Client certificate chain (PEM) to present to the local HTTPS server.
    pub fn local_cert(mut self, path: impl Into<PathBuf>) -> Self {
        self.local_cert = Some(path.into());
        self
    }

    /// Private key (PEM) matching [`local_cert`](Self::local_cert).
    pub fn local_key(mut self, path: impl Into<PathBuf>) -> Self {
        self.local_key = Some(path.into());
        self
    }

    /// Trust these certificates (PEM) for the local HTTPS server instead of the system roots.
    pub fn local_ca(mut self, path: impl Into<PathBuf>) -> Self {
        self.local_ca = Some(path.into());
        self
    }

    /// Skip certificate checks for the local HTTPS server. Cert, key and CA options are ignored.
    pub fn allow_invalid_cert(mut self, enabled: bool) -> Self {
        self.allow_invalid_cert = enabled;
        self
    }

    /// Register with the tunnel server and start forwarding.
    ///
    /// Waits for as long as the tunnel server is unreachable, retrying every second.
    /// Must be called from within a Tokio runtime.
    pub async fn open(self) -> Result<Tunnel, Error> {
        Tunnel::open(self).await
    }
}
