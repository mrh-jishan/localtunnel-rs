use std::{io, time::Duration};

use tokio::net::{TcpListener, ToSocketAddrs};

use super::Server;

/// Configuration for a server. Build with [`Config::new`], then [`bind`](Config::bind) it.
#[derive(Debug, Clone)]
pub struct Config {
    pub(super) domain: Option<String>,
    pub(super) secure: bool,
    pub(super) landing_page: String,
    pub(super) limits: Limits,
}

/// Limits that apply to each tunnel.
#[derive(Debug, Clone, Copy)]
pub(super) struct Limits {
    pub max_sockets: usize,
    /// How long a tunnel may be without connections before it is removed.
    pub grace_period: Duration,
    /// How long a visitor waits for a free tunnel connection.
    pub queue_timeout: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            domain: None,
            secure: false,
            landing_page: "https://localtunnel.github.io/www/".to_owned(),
            limits: Limits {
                max_sockets: 10,
                grace_period: Duration::from_secs(1),
                queue_timeout: Duration::from_secs(30),
            },
        }
    }
}

impl Config {
    pub fn new() -> Self {
        Self::default()
    }

    /// Base domain below which tunnels live. Required if that is itself a subdomain, such as
    /// `lt.example.com`. Otherwise it is derived from the public suffix list.
    pub fn domain(mut self, domain: impl AsRef<str>) -> Self {
        self.domain = Some(domain.as_ref().trim_matches('.').to_ascii_lowercase());
        self
    }

    /// Hand out `https` URLs, for use behind a proxy that terminates TLS.
    pub fn secure(mut self, enabled: bool) -> Self {
        self.secure = enabled;
        self
    }

    /// Where to redirect visitors of the base domain.
    pub fn landing_page(mut self, url: impl Into<String>) -> Self {
        self.landing_page = url.into();
        self
    }

    /// Number of connections each tunnel may have open at a time. At least 1, 10 by default.
    pub fn max_sockets(mut self, count: usize) -> Self {
        self.limits.max_sockets = count.max(1);
        self
    }

    /// How long a tunnel survives without any connection. One second by default.
    pub fn grace_period(mut self, period: Duration) -> Self {
        self.limits.grace_period = period;
        self
    }

    /// How long a request waits for a free tunnel connection. 30 seconds by default.
    pub fn queue_timeout(mut self, timeout: Duration) -> Self {
        self.limits.queue_timeout = timeout;
        self
    }

    /// Listen for visitors and registrations on `address`.
    pub async fn bind(self, address: impl ToSocketAddrs) -> io::Result<Server> {
        Ok(Server::new(self, TcpListener::bind(address).await?))
    }
}
