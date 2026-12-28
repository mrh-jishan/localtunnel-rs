//! The tunnel server. Start with [`Config`].
//!
//! ```no_run
//! # async fn run() -> std::io::Result<()> {
//! use localtunnel::server::Config;
//!
//! let server = Config::new().domain("tunnel.example.com").bind(("0.0.0.0", 3000)).await?;
//! server.run().await;
//! # Ok(())
//! # }
//! ```

mod config;
mod name;
mod pool;
mod proxy;
mod registry;
mod router;
mod service;

pub use config::Config;
pub use service::Server;
