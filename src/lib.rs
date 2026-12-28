//! Expose a local server to the world.
//!
//! * [`client`] registers a tunnel and forwards its traffic to a local port.
//! * [`server`] hands out tunnels and routes visitors to them by subdomain.
//!
//! Both speak the protocol of the original Node.js implementation, so either side can be
//! combined with it.
//!
//! ```no_run
//! # async fn run() -> Result<(), localtunnel::client::Error> {
//! use localtunnel::client::Options;
//!
//! let mut tunnel = Options::new(3000).subdomain("my-app").open().await?;
//! println!("your url is: {}", tunnel.url());
//!
//! while let Some(event) = tunnel.next_event().await {
//!     println!("{event:?}");
//! }
//! # Ok(())
//! # }
//! ```

pub mod client;
mod net;
mod protocol;
pub mod server;
