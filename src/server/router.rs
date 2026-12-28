//! Decides what to do with each incoming request.

use std::{convert::Infallible, sync::Arc};

use http_body_util::{BodyExt, Full, combinators::BoxBody};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    header::{self, HeaderValue},
};
use serde::Serialize;
use tracing::{debug, error};

use super::{Config, name, registry::Registry};
use crate::protocol::{Registration, Rejection};

pub(super) type Body = BoxBody<Bytes, hyper::Error>;

#[derive(Debug)]
pub(super) struct Router {
    config: Config,
    registry: Arc<Registry>,
}

#[derive(Serialize)]
struct ServerStatus {
    tunnels: usize,
}

#[derive(Serialize)]
struct TunnelStatus {
    connected_sockets: usize,
}

impl Router {
    pub fn new(config: Config) -> Self {
        Self {
            registry: Arc::new(Registry::new(config.limits)),
            config,
        }
    }

    pub async fn route(&self, request: Request<Incoming>) -> Result<Response<Body>, Infallible> {
        let host = request.headers().get(header::HOST);
        let Some(host) = host.and_then(|host| host.to_str().ok()).map(str::to_owned) else {
            return Ok(text(StatusCode::BAD_REQUEST, "Host header is required"));
        };
        Ok(
            match name::from_host(&host, self.config.domain.as_deref()) {
                Some(name) => self.visit(&name, request).await,
                None => self.api(&host, &request).await,
            },
        )
    }

    /// A request for the site behind a tunnel.
    async fn visit(&self, name: &str, request: Request<Incoming>) -> Response<Body> {
        let Some(proxy) = self.registry.get(name) else {
            return text(StatusCode::NOT_FOUND, "404");
        };
        debug!(name, method = %request.method(), uri = %request.uri(), "request");
        proxy.handle(request).await.unwrap_or_else(|err| {
            debug!(name, "request failed: {err}");
            text(err.status(), &err.to_string())
        })
    }

    /// A request for the tunnel server itself.
    async fn api<B>(&self, host: &str, request: &Request<B>) -> Response<Body> {
        if request.method() != Method::GET && request.method() != Method::HEAD {
            return text(StatusCode::METHOD_NOT_ALLOWED, "Method Not Allowed");
        }
        // Link checkers and the like must not create tunnels.
        let may_register = request.method() == Method::GET;

        let segments: Vec<&str> = request.uri().path()[1..].split('/').collect();
        match segments[..] {
            [""] if may_register && wants_new(request.uri().query()) => {
                self.register(host, None).await
            }
            [""] => redirect(&self.config.landing_page),
            ["api", "status"] => json(
                StatusCode::OK,
                &ServerStatus {
                    tunnels: self.registry.len(),
                },
            ),
            ["api", "tunnels", name, "status"] => match self.registry.get(name) {
                Some(proxy) => json(
                    StatusCode::OK,
                    &TunnelStatus {
                        connected_sockets: proxy.connected(),
                    },
                ),
                None => not_found(),
            },
            [name] if may_register => {
                if name::is_valid(name) {
                    self.register(host, Some(name)).await
                } else {
                    reject(StatusCode::FORBIDDEN, name::RULES)
                }
            }
            _ => not_found(),
        }
    }

    async fn register(&self, host: &str, requested: Option<&str>) -> Response<Body> {
        let tunnel = match self.registry.register(requested).await {
            Ok(tunnel) => tunnel,
            Err(err) => {
                error!("could not create tunnel: {err}");
                return reject(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "The server could not create a tunnel.",
                );
            }
        };
        let scheme = if self.config.secure { "https" } else { "http" };
        json(
            StatusCode::OK,
            &Registration {
                url: format!("{scheme}://{}.{host}", tunnel.name),
                id: tunnel.name,
                ip: None,
                port: tunnel.port,
                cached_url: None,
                max_conn_count: Some(self.config.limits.max_sockets),
            },
        )
    }
}

fn wants_new(query: Option<&str>) -> bool {
    query.is_some_and(|query| {
        query
            .split('&')
            .any(|pair| pair.split('=').next() == Some("new"))
    })
}

fn respond(
    status: StatusCode,
    content_type: &'static str,
    body: impl Into<Bytes>,
) -> Response<Body> {
    let body = Full::new(body.into()).map_err(|never| match never {});
    let mut response = Response::new(body.boxed());
    *response.status_mut() = status;
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    response
}

fn text(status: StatusCode, message: &str) -> Response<Body> {
    respond(status, "text/plain; charset=utf-8", message.to_owned())
}

fn json(status: StatusCode, value: &impl Serialize) -> Response<Body> {
    let body = serde_json::to_vec(value).expect("plain structs always serialize");
    respond(status, "application/json; charset=utf-8", body)
}

fn reject(status: StatusCode, message: &str) -> Response<Body> {
    let message = message.to_owned();
    json(status, &Rejection { message })
}

fn not_found() -> Response<Body> {
    text(StatusCode::NOT_FOUND, "Not Found")
}

fn redirect(location: &str) -> Response<Body> {
    let mut response = text(StatusCode::FOUND, "Redirecting");
    match HeaderValue::from_str(location) {
        Ok(location) => {
            response.headers_mut().insert(header::LOCATION, location);
            response
        }
        Err(_) => not_found(),
    }
}
