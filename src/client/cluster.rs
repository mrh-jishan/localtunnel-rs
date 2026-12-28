use std::{
    io,
    net::SocketAddr,
    pin::pin,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, Interest},
    net::{TcpStream, ToSocketAddrs},
    sync::broadcast,
    time::{sleep, timeout},
};
use tracing::{debug, warn};

use super::{Error, Event, request_stream::RequestStream, tls::LocalTls};
use crate::net::enable_keepalive;

const RETRY_DELAY: Duration = Duration::from_secs(1);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// A connection dropped unused within `SHORT_LIVED` is replaced after `REOPEN_DELAY`, so that a
/// server turning us away is not hammered. Servers forget a tunnel that is offline for a second,
/// so the delay must stay well below that.
const SHORT_LIVED: Duration = Duration::from_secs(1);
const REOPEN_DELAY: Duration = Duration::from_millis(250);
/// How long one direction may keep draining after the other has ended.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

/// Shared state of the connections that make up one tunnel.
pub(crate) struct Cluster {
    pub remote_host: String,
    pub remote_port: u16,
    pub local_host: String,
    pub local_port: u16,
    /// Where the local server was last reached.
    pub local_address: Mutex<Option<SocketAddr>>,
    /// Replacement for the `Host` header, if any.
    pub rewrite_host: Option<String>,
    pub tls: Option<LocalTls>,
    pub events: broadcast::Sender<Event>,
}

enum Upstream {
    RemoteEnded,
    LocalEnded,
}

impl Cluster {
    /// Keep one connection to the tunnel server open, replacing it whenever it ends.
    pub async fn run(self: Arc<Self>) {
        loop {
            let remote = match self.connect_remote().await {
                Ok(remote) => remote,
                Err(err) => {
                    if err.kind() == io::ErrorKind::ConnectionRefused {
                        let address = format!("{}:{}", self.remote_host, self.remote_port);
                        self.emit(Event::Error(Arc::new(Error::ConnectionRefused(address))));
                    } else {
                        warn!("could not connect to tunnel server: {err}, retrying in 1s");
                    }
                    sleep(RETRY_DELAY).await;
                    continue;
                }
            };
            debug!("tunnel connection open");
            let opened = Instant::now();
            let used = self.serve(remote).await;
            debug!(used, "tunnel connection ended");
            if !used && opened.elapsed() < SHORT_LIVED {
                sleep(REOPEN_DELAY).await;
            }
        }
    }

    fn emit(&self, event: Event) {
        // Fails only when nobody is listening.
        let _ = self.events.send(event);
    }

    async fn connect_remote(&self) -> io::Result<TcpStream> {
        let stream = connect((self.remote_host.as_str(), self.remote_port)).await?;
        enable_keepalive(&stream)?;
        Ok(stream)
    }

    /// Forward one tunnel connection. Returns whether any request arrived on it.
    async fn serve(&self, remote: TcpStream) -> bool {
        // Connect locally only once there is a request, so idle tunnel connections do not
        // occupy the local server.
        if !matches!(remote.peek(&mut [0]).await, Ok(1..)) {
            return false;
        }

        let Some(local) = self.connect_local(&remote).await else {
            return true;
        };
        match &self.tls {
            None => self.forward(remote, local).await,
            Some(tls) => match tls.connect(local).await {
                Ok(local) => self.forward(remote, local).await,
                Err(err) => warn!("TLS handshake with local server failed: {err}"),
            },
        }
        true
    }

    /// Connect to the local server. While it is down, probably restarting, the request is held
    /// back until it returns or `remote` is closed.
    async fn connect_local(&self, remote: &TcpStream) -> Option<TcpStream> {
        let mut warned = false;
        loop {
            let err = match self.dial_local().await {
                Ok(local) => return Some(local),
                Err(err) => err,
            };
            let address = format!("{}:{}", self.local_host, self.local_port);
            if !matches!(
                err.kind(),
                io::ErrorKind::ConnectionRefused | io::ErrorKind::ConnectionReset
            ) {
                warn!("could not connect to local server {address}: {err}");
                return None;
            }
            if !warned {
                warn!("local server {address} is not reachable: {err}, retrying every 1s");
                warned = true;
            }
            sleep(RETRY_DELAY).await;

            // The request is still unread, so this returns at once.
            let ready = remote.ready(Interest::READABLE).await.ok()?;
            if ready.is_read_closed() {
                return None;
            }
        }
    }

    /// `localhost` usually stands for both `::1` and `127.0.0.1`, with a server on only one of
    /// them. Start with the one that worked before, as Windows takes seconds to refuse the other.
    async fn dial_local(&self) -> io::Result<TcpStream> {
        let known = *self.local_address.lock().unwrap();
        if let Some(address) = known
            && let Ok(stream) = connect(address).await
        {
            return Ok(stream);
        }
        let stream = connect((self.local_host.as_str(), self.local_port)).await?;
        *self.local_address.lock().unwrap() = stream.peer_addr().ok();
        Ok(stream)
    }

    async fn forward<L>(&self, mut remote: TcpStream, local: L)
    where
        L: AsyncRead + AsyncWrite,
    {
        let (mut remote_read, mut remote_write) = remote.split();
        let (mut local_read, mut local_write) = tokio::io::split(local);

        let mut upstream = pin!(async {
            let mut requests = RequestStream::new(self.rewrite_host.as_deref());
            let mut input = vec![0; 16 * 1024];
            let mut output = Vec::with_capacity(16 * 1024);
            loop {
                let count = remote_read.read(&mut input).await.unwrap_or(0);
                output.clear();
                if count == 0 {
                    requests.finish(&mut output);
                } else {
                    requests.feed(&input[..count], &mut output, |request| {
                        self.emit(Event::Request(request));
                    });
                }
                let written = async {
                    local_write.write_all(&output).await?;
                    local_write.flush().await
                };
                if written.await.is_err() {
                    return Upstream::LocalEnded;
                }
                if count == 0 {
                    let _ = local_write.shutdown().await;
                    return Upstream::RemoteEnded;
                }
            }
        });
        let mut downstream = pin!(async {
            let _ = tokio::io::copy(&mut local_read, &mut remote_write).await;
            let _ = remote_write.shutdown().await;
        });

        tokio::select! {
            end = &mut upstream => match end {
                // The visitor is gone. Do not let an endless response hold on to the connection.
                Upstream::RemoteEnded => drop(timeout(DRAIN_TIMEOUT, downstream).await),
                // The local server stopped reading, but may have answered already.
                Upstream::LocalEnded => downstream.await,
            },
            () = &mut downstream => drop(timeout(DRAIN_TIMEOUT, upstream).await),
        }
    }
}

async fn connect(address: impl ToSocketAddrs) -> io::Result<TcpStream> {
    let stream = timeout(CONNECT_TIMEOUT, TcpStream::connect(address)).await??;
    stream.set_nodelay(true)?;
    Ok(stream)
}
