//! What client and server say to each other when a tunnel is registered.
//!
//! The client sends `GET /?new` for a random name or `GET /<name>` for a specific one. It then
//! opens up to `max_conn_count` TCP connections to `port`, over which the server sends plain
//! HTTP/1.1 requests.

use serde::{Deserialize, Serialize};

/// Successful answer to a registration.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Registration {
    pub id: String,
    /// Address to connect to, if it differs from that of the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip: Option<String>,
    pub port: u16,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_url: Option<String>,
    pub max_conn_count: Option<usize>,
}

/// Body of an error response.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Rejection {
    pub message: String,
}
