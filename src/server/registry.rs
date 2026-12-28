//! The tunnels that currently exist.

use std::{
    collections::{HashMap, hash_map::Entry},
    io,
    sync::{Arc, Mutex, MutexGuard},
};

use tokio::task::AbortHandle;
use tracing::debug;

use super::{config::Limits, name, pool::Pool, proxy::Proxy};

/// A registered tunnel. Stops accepting connections when dropped.
#[derive(Debug)]
struct Tunnel {
    proxy: Arc<Proxy>,
    supervisor: AbortHandle,
}

impl Drop for Tunnel {
    fn drop(&mut self) {
        self.supervisor.abort();
    }
}

/// Details of a new tunnel.
#[derive(Debug)]
pub(super) struct Registered {
    pub name: String,
    pub port: u16,
}

#[derive(Debug)]
pub(super) struct Registry {
    limits: Limits,
    tunnels: Mutex<HashMap<String, Tunnel>>,
}

impl Registry {
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            tunnels: Mutex::default(),
        }
    }

    /// Create a tunnel. It gets a random name if none is requested or the requested one is taken.
    pub async fn register(self: &Arc<Self>, requested: Option<&str>) -> io::Result<Registered> {
        let (pool, handle) = Pool::bind(self.limits).await?;
        let port = pool.port()?;

        let mut tunnels = self.tunnels();
        let mut name = requested.map_or_else(name::random, str::to_owned);
        let slot = loop {
            match tunnels.entry(name) {
                Entry::Vacant(slot) => break slot,
                Entry::Occupied(_) => name = name::random(),
            }
        };
        let name = slot.key().clone();
        debug!(name, port, "tunnel registered");

        // Weak, so that dropping the registry ends all tunnels.
        let registry = Arc::downgrade(self);
        let supervisor = tokio::spawn({
            let name = name.clone();
            async move {
                pool.run().await;
                debug!(name, "tunnel removed");
                if let Some(registry) = registry.upgrade() {
                    registry.tunnels().remove(&name);
                }
            }
        });
        slot.insert(Tunnel {
            proxy: Arc::new(Proxy::new(handle)),
            supervisor: supervisor.abort_handle(),
        });
        Ok(Registered { name, port })
    }

    pub fn get(&self, name: &str) -> Option<Arc<Proxy>> {
        self.tunnels()
            .get(name)
            .map(|tunnel| Arc::clone(&tunnel.proxy))
    }

    pub fn len(&self) -> usize {
        self.tunnels().len()
    }

    fn tunnels(&self) -> MutexGuard<'_, HashMap<String, Tunnel>> {
        self.tunnels.lock().unwrap()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::{net::TcpStream, time::sleep};

    use super::*;
    use crate::server::Config;

    fn registry() -> Arc<Registry> {
        let config = Config::new()
            .max_sockets(2)
            .grace_period(Duration::from_millis(200));
        Arc::new(Registry::new(config.limits))
    }

    async fn is_open(stream: &TcpStream) -> bool {
        tokio::time::timeout(Duration::from_millis(100), stream.peek(&mut [0]))
            .await
            .is_err()
    }

    #[tokio::test]
    async fn assigns_another_name_if_taken() {
        let registry = registry();
        let first = registry.register(Some("foobar")).await.unwrap();
        let second = registry.register(Some("foobar")).await.unwrap();
        assert_eq!(first.name, "foobar");
        assert_ne!(second.name, "foobar");
        assert_eq!(registry.len(), 2);
    }

    #[tokio::test]
    async fn removes_only_abandoned_tunnels() {
        let registry = registry();
        let foo = registry.register(Some("foo")).await.unwrap();
        registry.register(Some("bar")).await.unwrap();
        let stream = TcpStream::connect(("127.0.0.1", foo.port)).await.unwrap();

        sleep(Duration::from_millis(500)).await;
        assert!(registry.get("bar").is_none(), "nobody connected");
        assert!(registry.get("foo").is_some());

        drop(stream);
        sleep(Duration::from_millis(50)).await;
        assert!(registry.get("foo").is_some(), "within the grace period");
        sleep(Duration::from_millis(500)).await;
        assert!(registry.get("foo").is_none());
        assert!(TcpStream::connect(("127.0.0.1", foo.port)).await.is_err());
    }

    #[tokio::test]
    async fn enforces_the_connection_limit() {
        let registry = registry();
        let foo = registry.register(Some("foo")).await.unwrap();
        let mut streams = Vec::new();
        for _ in 0..3 {
            streams.push(TcpStream::connect(("127.0.0.1", foo.port)).await.unwrap());
        }
        assert!(is_open(&streams[0]).await);
        assert!(is_open(&streams[1]).await);
        assert!(!is_open(&streams[2]).await);
        assert_eq!(registry.get("foo").unwrap().connected(), 2);
    }
}
