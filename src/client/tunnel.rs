use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use reqwest::{StatusCode, Url};
use tokio::{
    sync::broadcast::{self, error::RecvError},
    task::JoinSet,
};
use tracing::{debug, warn};

use super::{Error, Options, RequestInfo, cluster::Cluster, tls::LocalTls};
use crate::protocol::{Registration, Rejection};

const RETRY_DELAY: Duration = Duration::from_secs(1);
const REGISTER_TIMEOUT: Duration = Duration::from_secs(30);
const EVENT_CAPACITY: usize = 256;
/// Sanity limit on the connection count a server can ask us to open.
const MAX_CONNECTIONS: usize = 256;

/// Something that happened on an open tunnel.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Event {
    /// A request came in through the tunnel.
    Request(RequestInfo),
    /// The tunnel is in trouble. It keeps retrying until closed.
    Error(Arc<Error>),
}

/// An open tunnel. Closes when dropped.
#[derive(Debug)]
pub struct Tunnel {
    id: String,
    url: String,
    cached_url: Option<String>,
    events: broadcast::Receiver<Event>,
    workers: JoinSet<()>,
}

impl Tunnel {
    pub(crate) async fn open(opts: Options) -> Result<Self, Error> {
        let (url, remote_host) = registration_url(&opts)?;
        let tls = opts.local_https.then(|| LocalTls::new(&opts)).transpose()?;

        let info = register(url).await?;
        debug!(?info, "got tunnel information");

        let (events_tx, events) = broadcast::channel(EVENT_CAPACITY);
        let cluster = Arc::new(Cluster {
            // Prefer the IP if the server returned one.
            remote_host: info.ip.unwrap_or(remote_host),
            remote_port: info.port,
            local_host: opts
                .local_host
                .clone()
                .unwrap_or_else(|| "localhost".to_owned()),
            local_port: opts.port,
            local_address: Mutex::default(),
            rewrite_host: opts.local_host,
            tls,
            events: events_tx,
        });

        let mut workers = JoinSet::new();
        for _ in 0..info.max_conn_count.unwrap_or(1).clamp(1, MAX_CONNECTIONS) {
            workers.spawn(Arc::clone(&cluster).run());
        }

        Ok(Self {
            id: info.id,
            url: info.url,
            cached_url: info.cached_url,
            events,
            workers,
        })
    }

    /// Name assigned by the server, normally the subdomain.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Public URL of the tunnel.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// URL that outlives the tunnel, offered by servers that cache resources.
    pub fn cached_url(&self) -> Option<&str> {
        self.cached_url.as_deref()
    }

    /// Wait for the next event. Returns `None` once the tunnel is closed.
    ///
    /// Reading events is optional: if they are not consumed, the oldest are discarded.
    pub async fn next_event(&mut self) -> Option<Event> {
        loop {
            match self.events.recv().await {
                Ok(event) => return Some(event),
                Err(RecvError::Lagged(count)) => debug!(count, "discarded unread events"),
                Err(RecvError::Closed) => return None,
            }
        }
    }

    /// Close every connection and stop forwarding.
    pub async fn close(&mut self) {
        self.workers.shutdown().await;
    }
}

/// Returns the URL to register at, and the host name tunnels connect to by default.
fn registration_url(opts: &Options) -> Result<(Url, String), Error> {
    let invalid = || Error::InvalidHost(opts.host.clone());
    let mut url = Url::parse(&opts.host).map_err(|_| invalid())?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(invalid());
    }
    // An IPv6 literal is bracketed in a URL but must not be when connecting.
    let host = url
        .host_str()
        .ok_or_else(invalid)?
        .trim_matches(['[', ']'])
        .to_owned();

    match opts.subdomain.as_deref().filter(|s| !s.is_empty()) {
        Some(name) => {
            url.path_segments_mut()
                .map_err(|_| invalid())?
                .pop_if_empty()
                .push(name);
        }
        None => url.set_query(Some("new")),
    }
    Ok((url, host))
}

async fn register(url: Url) -> Result<Registration, Error> {
    let client = reqwest::Client::builder()
        .timeout(REGISTER_TIMEOUT)
        .build()?;
    loop {
        match try_register(&client, url.clone()).await? {
            Ok(info) => return Ok(info),
            Err(reason) => warn!("tunnel server offline: {reason}, retrying in 1s"),
        }
        tokio::time::sleep(RETRY_DELAY).await;
    }
}

/// The outer error is final, the inner one is a reason to try again.
async fn try_register(
    client: &reqwest::Client,
    url: Url,
) -> Result<Result<Registration, String>, Error> {
    let response = match client.get(url).send().await {
        Ok(response) => response,
        Err(err) => return Ok(Err(describe(&err))),
    };
    let status = response.status();
    let body = match response.bytes().await {
        Ok(body) => body,
        Err(err) => return Ok(Err(describe(&err))),
    };

    if status.is_success() {
        return Ok(serde_json::from_slice(&body)
            .map_err(|err| format!("unexpected response from server: {err}")));
    }

    let message = serde_json::from_slice::<Rejection>(&body).map_or_else(
        |_| "localtunnel server returned an error, please try again".to_owned(),
        |rejection| rejection.message,
    );
    let temporary = matches!(
        status,
        StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS
    );
    if status.is_client_error() && !temporary {
        return Err(Error::Rejected {
            status: status.as_u16(),
            message,
        });
    }
    Ok(Err(format!("{status}: {message}")))
}

/// reqwest hides the useful part (e.g. "connection refused") in the source chain.
fn describe(err: &reqwest::Error) -> String {
    let mut text = err.to_string();
    let mut source = std::error::Error::source(err);
    while let Some(cause) = source {
        text = format!("{text}: {cause}");
        source = cause.source();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(opts: Options) -> String {
        registration_url(&opts).unwrap().0.to_string()
    }

    #[test]
    fn builds_registration_urls() {
        let opts = Options::new(1);
        assert_eq!(url(opts.clone()), "https://localtunnel.me/?new");
        assert_eq!(
            url(opts.clone().subdomain("abc")),
            "https://localtunnel.me/abc"
        );
        assert_eq!(
            url(opts.clone().subdomain("")),
            "https://localtunnel.me/?new"
        );
        assert_eq!(
            url(opts.host("http://x.test:81/").subdomain("a/b?c")),
            "http://x.test:81/a%2Fb%3Fc"
        );
    }

    #[test]
    fn extracts_the_remote_host() {
        let host = |h: &str| registration_url(&Options::new(1).host(h)).map(|(_, host)| host);
        assert_eq!(host("http://x.test:81").unwrap(), "x.test");
        assert_eq!(host("http://[::1]:81").unwrap(), "::1");
        assert!(matches!(host("my-laptop"), Err(Error::InvalidHost(_))));
        assert!(matches!(host("ftp://x.test"), Err(Error::InvalidHost(_))));
    }
}
