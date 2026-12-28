use std::{io, net::SocketAddr, sync::Arc, time::Duration};

use hyper::{server::conn::http1, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use tokio::{net::TcpListener, task::JoinSet, time::sleep};
use tracing::{debug, warn};

use super::{Config, router::Router};

const ACCEPT_RETRY_DELAY: Duration = Duration::from_millis(100);

/// A server that is ready to run.
#[derive(Debug)]
pub struct Server {
    listener: TcpListener,
    router: Arc<Router>,
}

impl Server {
    pub(super) fn new(config: Config, listener: TcpListener) -> Self {
        Self {
            listener,
            router: Arc::new(Router::new(config)),
        }
    }

    /// The address the server listens on.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.listener.local_addr()
    }

    /// Serve forever. Drop the future to stop, which also closes all tunnels.
    pub async fn run(self) {
        // Bounds the time to receive request heads. Needs a timer to have an effect.
        let mut http = http1::Builder::new();
        http.timer(TokioTimer::new());

        let mut connections = JoinSet::new();
        loop {
            let stream = tokio::select! {
                accepted = self.listener.accept() => match accepted {
                    Ok((stream, _)) => stream,
                    Err(err) => {
                        // For example out of file descriptors.
                        warn!("could not accept connection: {err}");
                        sleep(ACCEPT_RETRY_DELAY).await;
                        continue;
                    }
                },
                Some(_) = connections.join_next() => continue,
            };
            let _ = stream.set_nodelay(true);

            let router = Arc::clone(&self.router);
            let service = service_fn(move |request| {
                let router = Arc::clone(&router);
                async move { router.route(request).await }
            });
            let connection = http
                .serve_connection(TokioIo::new(stream), service)
                .with_upgrades();
            connections.spawn(async move {
                if let Err(err) = connection.await {
                    debug!("visitor connection failed: {err}");
                }
            });
        }
    }
}
