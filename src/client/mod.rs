//! The tunnel client. Start with [`Options`].

mod cluster;
mod error;
mod options;
mod request_stream;
mod tls;
mod tunnel;

pub use error::Error;
pub use options::{DEFAULT_HOST, Options};
pub use request_stream::RequestInfo;
pub use tunnel::{Event, Tunnel};
