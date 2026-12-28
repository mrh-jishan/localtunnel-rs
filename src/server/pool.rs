//! The TCP connections a client keeps open to serve requests.
//!
//! Every idle connection is watched by its own task, which either hands it to a waiting request
//! or notices that the client closed it.

use std::{
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
    time::Duration,
};

use socket2::{Domain, Protocol, Socket, Type};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::{TcpListener, TcpStream},
    sync::{Mutex, mpsc, oneshot, watch},
    task::JoinSet,
    time::{sleep, timeout},
};
use tracing::{debug, warn};

use super::config::Limits;
use crate::net::enable_keepalive;

const LISTEN_BACKLOG: i32 = 128;
const ACCEPT_RETRY_DELAY: Duration = Duration::from_millis(100);

#[derive(Debug, thiserror::Error)]
pub(super) enum LeaseError {
    #[error("the tunnel was closed")]
    Closed,
    #[error("no tunnel connection became available in time")]
    TimedOut,
}

type Waiter = oneshot::Sender<TunnelStream>;

/// Requests connections from a [`Pool`].
#[derive(Debug)]
pub(super) struct PoolHandle {
    waiters: mpsc::UnboundedSender<Waiter>,
    connected: watch::Receiver<usize>,
    queue_timeout: Duration,
}

impl PoolHandle {
    /// Take a connection out of the pool, waiting for one if necessary.
    pub async fn lease(&self) -> Result<TunnelStream, LeaseError> {
        let (waiter, stream) = oneshot::channel();
        self.waiters.send(waiter).map_err(|_| LeaseError::Closed)?;
        timeout(self.queue_timeout, stream)
            .await
            .map_err(|_| LeaseError::TimedOut)?
            .map_err(|_| LeaseError::Closed)
    }

    pub fn connected(&self) -> usize {
        *self.connected.borrow()
    }
}

/// Accepts the connections of one client.
#[derive(Debug)]
pub(super) struct Pool {
    listener: TcpListener,
    limits: Limits,
    waiters: Arc<Mutex<mpsc::UnboundedReceiver<Waiter>>>,
    connected: watch::Sender<usize>,
}

impl Pool {
    /// Listen on a port picked by the operating system.
    pub async fn bind(limits: Limits) -> io::Result<(Self, PoolHandle)> {
        // IPv6 may be disabled.
        let listener = match bind_dual_stack() {
            Ok(listener) => listener,
            Err(_) => TcpListener::bind((Ipv4Addr::UNSPECIFIED, 0)).await?,
        };
        let (waiters_tx, waiters) = mpsc::unbounded_channel();
        let (connected, connected_rx) = watch::channel(0);
        let handle = PoolHandle {
            waiters: waiters_tx,
            connected: connected_rx,
            queue_timeout: limits.queue_timeout,
        };
        let pool = Self {
            listener,
            limits,
            waiters: Arc::new(Mutex::new(waiters)),
            connected,
        };
        Ok((pool, handle))
    }

    pub fn port(&self) -> io::Result<u16> {
        Ok(self.listener.local_addr()?.port())
    }

    /// Serve until the client has been gone for the grace period.
    pub async fn run(self) {
        tokio::select! {
            () = self.accept() => {}
            () = self.abandoned() => {}
        }
    }

    async fn accept(&self) {
        let mut idle = JoinSet::new();
        loop {
            let stream = tokio::select! {
                accepted = self.listener.accept() => match accepted {
                    Ok((stream, _)) => stream,
                    Err(err) => {
                        warn!("could not accept tunnel connection: {err}");
                        sleep(ACCEPT_RETRY_DELAY).await;
                        continue;
                    }
                },
                Some(_) = idle.join_next() => continue,
            };
            // Only this loop adds connections, so the limit cannot be overrun.
            if *self.connected.borrow() >= self.limits.max_sockets {
                debug!("no more tunnel connections allowed");
                continue;
            }
            if let Err(err) = stream
                .set_nodelay(true)
                .and_then(|()| enable_keepalive(&stream))
            {
                debug!("dropping broken tunnel connection: {err}");
                continue;
            }
            let stream = TunnelStream::new(stream, self.connected.clone());
            idle.spawn(offer(stream, Arc::clone(&self.waiters)));
        }
    }

    async fn abandoned(&self) {
        let mut connected = self.connected.subscribe();
        loop {
            // `wait_for` fails only once the sender is gone, and `self` holds on to it.
            let online = connected.wait_for(|&count| count > 0);
            if timeout(self.limits.grace_period, online).await.is_err() {
                return;
            }
            let _ = connected.wait_for(|&count| count == 0).await;
        }
    }
}

/// Listen on all IPv4 and IPv6 addresses. Not every platform does both by default.
fn bind_dual_stack() -> io::Result<TcpListener> {
    let socket = Socket::new(Domain::IPV6, Type::STREAM, Some(Protocol::TCP))?;
    socket.set_only_v6(false)?;
    socket.set_nonblocking(true)?;
    socket.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, 0)).into())?;
    socket.listen(LISTEN_BACKLOG)?;
    TcpListener::from_std(socket.into())
}

/// Keep an idle connection until a request takes it or it is closed.
async fn offer(mut stream: TunnelStream, waiters: Arc<Mutex<mpsc::UnboundedReceiver<Waiter>>>) {
    let mut probe = [0];
    loop {
        let waiter = tokio::select! {
            biased;
            // There is nothing to say before a request, so any data also means it is unusable.
            _ = stream.inner.peek(&mut probe) => return,
            waiter = async { waiters.lock().await.recv().await } => waiter,
        };
        let Some(waiter) = waiter else { return };
        match waiter.send(stream) {
            Ok(()) => return,
            // The request gave up in the meantime.
            Err(returned) => stream = returned,
        }
    }
}

/// A connection to the client, counted for as long as it exists.
#[derive(Debug)]
pub(super) struct TunnelStream {
    inner: TcpStream,
    connected: watch::Sender<usize>,
}

impl TunnelStream {
    fn new(inner: TcpStream, connected: watch::Sender<usize>) -> Self {
        connected.send_modify(|count| *count += 1);
        Self { inner, connected }
    }
}

impl Drop for TunnelStream {
    fn drop(&mut self) {
        self.connected.send_modify(|count| *count -= 1);
    }
}

impl AsyncRead for TunnelStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl AsyncWrite for TunnelStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}
