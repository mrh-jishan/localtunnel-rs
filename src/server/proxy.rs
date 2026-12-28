//! Sending visitor requests through a tunnel.

use std::sync::{Arc, Mutex};

use http_body_util::BodyExt;
use hyper::{
    HeaderMap, Request, Response, StatusCode, Version,
    body::Incoming,
    client::conn::http1::{self, SendRequest},
    header::{self, HeaderName},
};
use hyper_util::rt::TokioIo;
use tracing::debug;

use super::{
    pool::{LeaseError, PoolHandle},
    router::Body,
};

/// Fresh connections to try when they turn out to be dead before the request was sent.
const MAX_ATTEMPTS: usize = 3;

const HOP_BY_HOP: [HeaderName; 4] = [
    header::CONNECTION,
    header::UPGRADE,
    HeaderName::from_static("keep-alive"),
    HeaderName::from_static("proxy-connection"),
];

#[derive(Debug, thiserror::Error)]
pub(super) enum ProxyError {
    #[error(transparent)]
    Lease(#[from] LeaseError),
    #[error("the tunnel connection failed: {0}")]
    Http(#[from] hyper::Error),
}

impl ProxyError {
    pub fn status(&self) -> StatusCode {
        match self {
            Self::Lease(LeaseError::TimedOut) => StatusCode::GATEWAY_TIMEOUT,
            Self::Lease(LeaseError::Closed) | Self::Http(_) => StatusCode::BAD_GATEWAY,
        }
    }
}

/// Speaks HTTP over the connections of a pool.
#[derive(Debug)]
pub(super) struct Proxy {
    pool: PoolHandle,
    /// One used connection is kept for the next request. The others are closed after use, so
    /// that the client replaces them with fresh ones, which can also serve upgrades.
    kept: Arc<Mutex<Option<SendRequest<Incoming>>>>,
}

impl Proxy {
    pub fn new(pool: PoolHandle) -> Self {
        Self {
            pool,
            kept: Arc::default(),
        }
    }

    pub fn connected(&self) -> usize {
        self.pool.connected()
    }

    pub async fn handle(
        &self,
        mut request: Request<Incoming>,
    ) -> Result<Response<Body>, ProxyError> {
        *request.version_mut() = Version::HTTP_11;
        if request.headers().contains_key(header::UPGRADE) {
            self.upgrade(request).await
        } else {
            self.forward(request).await
        }
    }

    async fn forward(&self, mut request: Request<Incoming>) -> Result<Response<Body>, ProxyError> {
        strip_hop_by_hop(request.headers_mut());

        let kept = self.kept.lock().unwrap().take();
        let (mut response, mut sender) = match kept {
            Some(mut sender) => match sender.try_send_request(request).await {
                Ok(response) => (response, sender),
                Err(mut err) => match err.take_message() {
                    // Closed while idle.
                    Some(request) => self.send_fresh(request).await?,
                    None => return Err(err.into_error().into()),
                },
            },
            None => self.send_fresh(request).await?,
        };

        let kept = Arc::clone(&self.kept);
        tokio::spawn(async move {
            // Ready once the response has been read to its end.
            if sender.ready().await.is_ok() {
                kept.lock().unwrap().get_or_insert(sender);
            }
        });

        strip_hop_by_hop(response.headers_mut());
        Ok(response.map(BodyExt::boxed))
    }

    async fn upgrade(&self, mut request: Request<Incoming>) -> Result<Response<Body>, ProxyError> {
        let visitor = hyper::upgrade::on(&mut request);
        let (mut response, _) = self.send_fresh(request).await?;

        if response.status() == StatusCode::SWITCHING_PROTOCOLS {
            let tunnel = hyper::upgrade::on(&mut response);
            tokio::spawn(async move {
                let (visitor, tunnel) = match tokio::try_join!(visitor, tunnel) {
                    Ok(upgraded) => upgraded,
                    Err(err) => return debug!("upgrade failed: {err}"),
                };
                let (mut visitor, mut tunnel) = (TokioIo::new(visitor), TokioIo::new(tunnel));
                let _ = tokio::io::copy_bidirectional(&mut visitor, &mut tunnel).await;
            });
        } else {
            strip_hop_by_hop(response.headers_mut());
        }
        Ok(response.map(BodyExt::boxed))
    }

    /// Send a request over a connection that has not been used before.
    async fn send_fresh(
        &self,
        mut request: Request<Incoming>,
    ) -> Result<(Response<Incoming>, SendRequest<Incoming>), ProxyError> {
        let mut attempt = 1;
        loop {
            let stream = self.pool.lease().await?;
            let (mut sender, connection) = http1::handshake(TokioIo::new(stream)).await?;
            tokio::spawn(async move {
                if let Err(err) = connection.with_upgrades().await {
                    debug!("tunnel connection failed: {err}");
                }
            });
            match sender.try_send_request(request).await {
                Ok(response) => return Ok((response, sender)),
                Err(mut err) => match err.take_message() {
                    Some(unsent) if attempt < MAX_ATTEMPTS => request = unsent,
                    _ => return Err(err.into_error().into()),
                },
            }
            attempt += 1;
        }
    }
}

/// Remove headers that concern a single connection rather than the message.
fn strip_hop_by_hop(headers: &mut HeaderMap) {
    let listed: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| name.trim().parse().ok())
        // These describe the message, whatever `Connection` says.
        .filter(|name| {
            ![
                header::HOST,
                header::CONTENT_LENGTH,
                header::TRANSFER_ENCODING,
            ]
            .contains(name)
        })
        .collect();
    for name in HOP_BY_HOP.iter().chain(&listed) {
        headers.remove(name);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_hop_by_hop_headers() {
        let mut headers = HeaderMap::new();
        for (name, value) in [
            ("host", "a"),
            ("connection", "keep-alive, X-Private, host"),
            ("keep-alive", "timeout=5"),
            ("x-private", "1"),
            ("x-public", "1"),
        ] {
            headers.insert(name, value.parse().unwrap());
        }
        strip_hop_by_hop(&mut headers);
        let mut left: Vec<_> = headers.keys().map(HeaderName::as_str).collect();
        left.sort_unstable();
        assert_eq!(left, ["host", "x-public"]);
    }
}
