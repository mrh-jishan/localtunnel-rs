//! Client and server working together over real sockets.

use std::{net::SocketAddr, path::PathBuf, sync::Arc, time::Duration};

use localtunnel::{
    client::{Error, Event, Options, Tunnel},
    server::Config,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::{sleep, timeout},
};

const DOMAIN: &str = "example.com";

async fn start_server(config: Config) -> (SocketAddr, JoinHandle<()>) {
    let server = config.domain(DOMAIN).bind("127.0.0.1:0").await.unwrap();
    let address = server.local_addr().unwrap();
    (address, tokio::spawn(server.run()))
}

/// Answers each request with its `Host` header, a line break and its body. Paths starting with
/// `/ws` are upgraded to an echo of raw bytes.
async fn serve_echo(stream: impl AsyncRead + AsyncWrite + Unpin) {
    let mut stream = BufReader::new(stream);
    loop {
        let (mut line, mut host, mut length) = (String::new(), String::new(), 0);
        if stream.read_line(&mut line).await.unwrap_or(0) == 0 {
            return;
        }
        let upgrade = line.starts_with("GET /ws");
        loop {
            line.clear();
            stream.read_line(&mut line).await.unwrap();
            let Some((name, value)) = line.trim_end().split_once(": ") else {
                break;
            };
            match name.to_ascii_lowercase().as_str() {
                "host" => host = value.to_owned(),
                "content-length" => length = value.parse().unwrap(),
                _ => {}
            }
        }
        if upgrade {
            let head =
                "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: echo\r\n\r\n";
            stream.write_all(head.as_bytes()).await.unwrap();
            let (mut read, mut write) = tokio::io::split(stream);
            let _ = tokio::io::copy(&mut read, &mut write).await;
            let _ = write.shutdown().await;
            return;
        }
        let mut body = vec![0; length];
        stream.read_exact(&mut body).await.unwrap();
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{host}\n",
            host.len() + 1 + length
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.write_all(&body).await.unwrap();
    }
}

fn accept_echo(listener: TcpListener) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            tokio::spawn(serve_echo(stream));
        }
    })
}

async fn start_echo() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    accept_echo(listener);
    port
}

fn options(server: SocketAddr, port: u16) -> Options {
    Options::new(port).host(format!("http://{server}"))
}

async fn request(server: SocketAddr, name: &str, head: &str, body: &[u8]) -> (String, Vec<u8>) {
    let mut stream = TcpStream::connect(server).await.unwrap();
    let head = format!(
        "{head} HTTP/1.1\r\nHost: {name}.{DOMAIN}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(body).await.unwrap();
    let mut response = Vec::new();
    timeout(Duration::from_secs(10), stream.read_to_end(&mut response))
        .await
        .expect("response in time")
        .unwrap();
    let split = response.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8(response[..split].to_vec()).unwrap();
    (head, response[split + 4..].to_vec())
}

async fn get(server: SocketAddr, tunnel: &Tunnel) -> (String, String) {
    let (head, body) = request(server, tunnel.id(), "GET /", b"").await;
    (head, String::from_utf8(body).unwrap())
}

#[tokio::test]
async fn forwards_requests_and_reports_them() {
    let (server, _task) = start_server(Config::new()).await;
    let mut tunnel = options(server, start_echo().await)
        .subdomain("my-app")
        .open()
        .await
        .unwrap();
    assert_eq!(tunnel.id(), "my-app");
    assert_eq!(tunnel.url(), format!("http://my-app.{server}"));

    let body: Vec<u8> = (0..=255).cycle().take(300_000).collect();
    let (head, echoed) = request(server, "my-app", "POST /up?x=1", &body).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    let expected = [format!("my-app.{DOMAIN}\n").as_bytes(), &body].concat();
    assert!(echoed == expected, "binary bodies survive");

    match tunnel.next_event().await {
        Some(Event::Request(info)) => {
            assert_eq!((&*info.method, &*info.path), ("POST", "/up?x=1"));
        }
        other => panic!("unexpected {other:?}"),
    }

    tunnel.close().await;
    assert!(tunnel.next_event().await.is_none());
}

#[tokio::test]
async fn overrides_the_host_header_on_every_request() {
    let (server, _task) = start_server(Config::new()).await;
    let tunnel = options(server, start_echo().await)
        .local_host("127.0.0.1")
        .open()
        .await
        .unwrap();
    for _ in 0..5 {
        assert_eq!(get(server, &tunnel).await.1, "127.0.0.1\n");
    }
}

#[tokio::test]
async fn handles_more_visitors_than_connections() {
    let (server, _task) = start_server(Config::new().max_sockets(3)).await;
    let tunnel = options(server, start_echo().await).open().await.unwrap();
    let name: Arc<str> = tunnel.id().into();
    let visitors: Vec<_> = (0..100)
        .map(|i| {
            let name = Arc::clone(&name);
            tokio::spawn(async move {
                let body = vec![i; 10_000];
                let (head, echoed) = request(server, &name, "PUT /", &body).await;
                assert!(head.starts_with("HTTP/1.1 200"), "{head}");
                assert!(echoed.ends_with(&body));
            })
        })
        .collect();
    for visitor in visitors {
        visitor.await.unwrap();
    }
}

#[tokio::test]
async fn supports_upgrades() {
    let (server, _task) = start_server(Config::new()).await;
    let tunnel = options(server, start_echo().await).open().await.unwrap();

    let mut stream = BufReader::new(TcpStream::connect(server).await.unwrap());
    let head = format!(
        "GET /ws HTTP/1.1\r\nHost: {}.{DOMAIN}\r\nConnection: Upgrade\r\nUpgrade: echo\r\n\r\n",
        tunnel.id()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut line = String::new();
    stream.read_line(&mut line).await.unwrap();
    assert!(line.starts_with("HTTP/1.1 101"), "{line}");
    while line != "\r\n" {
        line.clear();
        stream.read_line(&mut line).await.unwrap();
    }
    for message in [&b"hello"[..], b"\x00\xff"] {
        stream.write_all(message).await.unwrap();
        let mut reply = vec![0; message.len()];
        stream.read_exact(&mut reply).await.unwrap();
        assert_eq!(reply, message);
    }
}

#[tokio::test]
async fn holds_requests_while_the_local_server_restarts() {
    let (server, _task) = start_server(Config::new()).await;
    let port = start_echo_later(Duration::from_millis(1500)).await;
    let tunnel = options(server, port).open().await.unwrap();
    let (head, _) = get(server, &tunnel).await;
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
}

async fn start_echo_later(delay: Duration) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    drop(listener);
    tokio::spawn(async move {
        sleep(delay).await;
        accept_echo(TcpListener::bind(address).await.unwrap());
    });
    address.port()
}

#[tokio::test]
async fn forwards_to_https_servers() {
    use tokio_rustls::{
        TlsAcceptor,
        rustls::{ServerConfig, crypto::aws_lc_rs, pki_types::PrivateKeyDer},
    };

    // Self-signed and marked as CA, which is what `openssl req -x509` creates.
    let key = rcgen::KeyPair::generate().unwrap();
    let mut params = rcgen::CertificateParams::new(["localhost".to_owned()]).unwrap();
    params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let cert = params.self_signed(&key).unwrap();
    let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
        )
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        loop {
            let (stream, _) = listener.accept().await.unwrap();
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                if let Ok(stream) = acceptor.accept(stream).await {
                    serve_echo(stream).await;
                }
            });
        }
    });
    let ca = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("local-ca.pem");
    std::fs::write(&ca, cert.pem()).unwrap();

    let (server, _task) = start_server(Config::new()).await;
    let opts = options(server, port).local_https(true);
    for (opts, status) in [
        (opts.clone().local_ca(&ca), "200"),
        (opts.clone().allow_invalid_cert(true), "200"),
        (opts.clone(), "502"),
        // Trusted, but issued for another name.
        (opts.local_ca(&ca).local_host("127.0.0.1"), "502"),
    ] {
        let tunnel = opts.open().await.unwrap();
        let (head, _) = get(server, &tunnel).await;
        assert_eq!(head.split(' ').nth(1), Some(status), "{head}");
    }
}

#[tokio::test]
async fn answers_visitors_when_the_client_is_gone() {
    let config = Config::new().grace_period(Duration::from_millis(200));
    let (server, _task) = start_server(config).await;
    let mut tunnel = options(server, start_echo().await).open().await.unwrap();
    get(server, &tunnel).await;
    tunnel.close().await;

    let (head, _) = get(server, &tunnel).await;
    assert!(head.starts_with("HTTP/1.1 502"), "{head}");
    sleep(Duration::from_millis(400)).await;
    let (head, _) = get(server, &tunnel).await;
    assert!(head.starts_with("HTTP/1.1 404"), "{head}");
}

#[tokio::test]
async fn reports_a_lost_server() {
    let (server, task) = start_server(Config::new()).await;
    let mut tunnel = options(server, start_echo().await).open().await.unwrap();
    get(server, &tunnel).await;
    task.abort();
    let refused = async {
        loop {
            match tunnel.next_event().await {
                Some(Event::Error(err)) => return err,
                Some(_) => {}
                None => panic!("tunnel closed"),
            }
        }
    };
    let err = timeout(Duration::from_secs(10), refused).await.unwrap();
    assert!(matches!(*err, Error::ConnectionRefused(_)), "{err}");
}

#[tokio::test]
async fn reports_rejected_subdomains() {
    let (server, _task) = start_server(Config::new()).await;
    let result = options(server, 1).subdomain("No").open().await;
    match result {
        Err(Error::Rejected { status, message }) => {
            assert_eq!(status, 403);
            assert!(message.starts_with("Invalid subdomain"), "{message}");
        }
        other => panic!("unexpected {other:?}"),
    }
}

#[tokio::test]
async fn serves_the_api() {
    let (server, _task) = start_server(Config::new()).await;
    // `request` always adds a name, so speak to the base domain by hand.
    let api = async |head: &str| {
        let mut stream = TcpStream::connect(server).await.unwrap();
        let head = format!("{head} HTTP/1.1\r\nHost: {DOMAIN}\r\nConnection: close\r\n\r\n");
        stream.write_all(head.as_bytes()).await.unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).await.unwrap();
        response
    };
    let response = api("GET /").await;
    assert!(response.starts_with("HTTP/1.1 302"), "{response}");
    assert!(response.contains("location: https://localtunnel.github.io/www/"));
    assert!(
        api("GET /api/tunnels/foobar/status")
            .await
            .starts_with("HTTP/1.1 404")
    );
    assert!(api("GET /api/status").await.ends_with(r#"{"tunnels":0}"#));
    assert!(api("HEAD /foobar").await.starts_with("HTTP/1.1 404"));
    assert!(api("POST /foobar").await.starts_with("HTTP/1.1 405"));
    assert!(api("GET /foo/bar").await.starts_with("HTTP/1.1 404"));

    let response = api("GET /foobar").await;
    assert!(response.contains(r#""id":"foobar""#), "{response}");
    assert!(
        response.contains(r#""url":"http://foobar.example.com""#),
        "{response}"
    );
    assert!(
        api("GET /api/tunnels/foobar/status")
            .await
            .ends_with(r#"{"connected_sockets":0}"#)
    );
    assert!(api("GET /api/status").await.ends_with(r#"{"tunnels":1}"#));
}
