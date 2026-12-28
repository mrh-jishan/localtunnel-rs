use std::{
    io::{self, IsTerminal},
    net::IpAddr,
    process::ExitCode,
};

use clap::Parser;
use localtunnel::server::Config;
use tracing::info;
use tracing_subscriber::EnvFilter;

/// Tunnel server for localtunnel clients
#[derive(Parser)]
#[command(name = "lt-server", version)]
struct Args {
    /// Listen on this port for outside requests
    #[arg(short, long, default_value_t = 80)]
    port: u16,

    /// IP address to bind to. Tunnel ports are always opened on all interfaces
    #[arg(long, default_value = "0.0.0.0")]
    address: IpAddr,

    /// Base domain name. Required when it is itself a subdomain, i.e. lt.example.com where
    /// clients will be client-app.lt.example.com
    #[arg(long)]
    domain: Option<String>,

    /// Hand out https URLs, for use behind a proxy that terminates TLS
    #[arg(long)]
    secure: bool,

    /// Maximum number of TCP sockets each client is allowed to establish at one time
    #[arg(long, default_value_t = 10)]
    max_sockets: usize,

    /// Redirect visitors of the base domain to this URL
    #[arg(long, value_name = "URL")]
    landing_page: Option<String>,
}

impl Args {
    fn config(&self) -> Config {
        let mut config = Config::new()
            .secure(self.secure)
            .max_sockets(self.max_sockets);
        if let Some(domain) = &self.domain {
            config = config.domain(domain);
        }
        if let Some(url) = &self.landing_page {
            config = config.landing_page(url);
        }
        config
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(io::stderr)
        .with_ansi(io::stderr().is_terminal())
        .init();

    match run(&args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!(
                "error: could not listen on {}:{}: {err}",
                args.address, args.port
            );
            ExitCode::FAILURE
        }
    }
}

async fn run(args: &Args) -> io::Result<()> {
    let server = args.config().bind((args.address, args.port)).await?;
    info!("server listening on {}", server.local_addr()?);
    tokio::select! {
        () = server.run() => {}
        result = shutdown_requested() => result?,
    }
    Ok(())
}

/// Handled explicitly because the default action does not apply to PID 1 in a container.
#[cfg(unix)]
async fn shutdown_requested() -> io::Result<()> {
    use tokio::signal::unix::{SignalKind, signal};

    let mut terminate = signal(SignalKind::terminate())?;
    tokio::select! {
        result = tokio::signal::ctrl_c() => result,
        _ = terminate.recv() => Ok(()),
    }
}

#[cfg(not(unix))]
async fn shutdown_requested() -> io::Result<()> {
    tokio::signal::ctrl_c().await
}
