use std::{
    io::{self, IsTerminal},
    path::PathBuf,
    process::ExitCode,
};

use clap::{ArgAction, Parser, builder::FalseyValueParser};
use localtunnel::client::{DEFAULT_HOST, Error, Event, Options};
use tracing_subscriber::EnvFilter;

/// Expose localhost to the world
#[derive(Parser)]
#[command(name = "lt", version, disable_help_flag = true)]
struct Args {
    /// Internal HTTP server port
    #[arg(short, long, env = "PORT")]
    port: u16,

    /// Upstream server providing forwarding
    #[arg(short, long, env = "HOST", default_value = DEFAULT_HOST)]
    host: String,

    /// Request this subdomain
    #[arg(short, long, env = "SUBDOMAIN")]
    subdomain: Option<String>,

    /// Tunnel traffic to this host instead of localhost, override Host header to this host
    #[arg(short, long, env = "LOCAL_HOST")]
    local_host: Option<String>,

    /// Tunnel traffic to a local HTTPS server
    #[arg(long, env = "LOCAL_HTTPS", value_parser = FalseyValueParser::new())]
    local_https: bool,

    /// Path to client certificate PEM file for local HTTPS server
    #[arg(long, env = "LOCAL_CERT", value_name = "PATH")]
    local_cert: Option<PathBuf>,

    /// Path to client certificate key file for local HTTPS server
    #[arg(long, env = "LOCAL_KEY", value_name = "PATH")]
    local_key: Option<PathBuf>,

    /// Path to certificate authority file for self-signed certificates
    #[arg(long, env = "LOCAL_CA", value_name = "PATH")]
    local_ca: Option<PathBuf>,

    /// Disable certificate checks for your local HTTPS server (ignore cert/key/ca options)
    #[arg(long, env = "ALLOW_INVALID_CERT", value_parser = FalseyValueParser::new())]
    allow_invalid_cert: bool,

    /// Opens the tunnel URL in your browser
    #[arg(short, long, env = "OPEN", value_parser = FalseyValueParser::new())]
    open: bool,

    /// Print basic request info
    #[arg(long, env = "PRINT_REQUESTS", value_parser = FalseyValueParser::new())]
    print_requests: bool,

    /// Show this help and exit
    // -h is taken by --host.
    #[arg(long, action = ArgAction::Help)]
    help: Option<bool>,
}

impl Args {
    fn options(&self) -> Options {
        let mut opts = Options::new(self.port)
            .host(&self.host)
            .local_https(self.local_https)
            .allow_invalid_cert(self.allow_invalid_cert);
        if let Some(name) = &self.subdomain {
            opts = opts.subdomain(name);
        }
        if let Some(host) = &self.local_host {
            opts = opts.local_host(host);
        }
        if let Some(path) = &self.local_cert {
            opts = opts.local_cert(path);
        }
        if let Some(path) = &self.local_key {
            opts = opts.local_key(path);
        }
        if let Some(path) = &self.local_ca {
            opts = opts.local_ca(path);
        }
        opts
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = Args::parse();
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .with_writer(io::stderr)
        .with_ansi(io::stderr().is_terminal())
        .init();

    match run(&args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run(args: &Args) -> Result<(), Box<dyn std::error::Error>> {
    let mut tunnel = args.options().open().await?;

    println!("your url is: {}", tunnel.url());
    if let Some(url) = tunnel.cached_url() {
        println!("your cachedUrl is: {url}");
    }
    if let Some(wanted) = args.subdomain.as_deref().filter(|s| !s.is_empty())
        && wanted != tunnel.id()
    {
        eprintln!("note: subdomain `{wanted}` was not available");
    }
    if args.open
        && let Err(err) = open::that_detached(tunnel.url())
    {
        eprintln!("could not open browser: {err}");
    }

    while let Some(event) = tunnel.next_event().await {
        match event {
            Event::Request(request) if args.print_requests => {
                let now = chrono::Local::now().format("%a %b %d %Y %H:%M:%S GMT%z");
                println!("{now} {} {}", request.method, request.path);
            }
            // The server has forgotten this tunnel, and only a new one would help.
            Event::Error(err) if matches!(*err, Error::ConnectionRefused(_)) => {
                return Err(err.into());
            }
            _ => {}
        }
    }
    Ok(())
}
