# localtunnel-rs

Expose your localhost to the world for easy testing and sharing. No need to mess with DNS or
deploy just to have others test your changes.

This is a Rust port of the [localtunnel client](https://github.com/localtunnel/localtunnel) and
[server](https://github.com/localtunnel/server), in a single package:

- `lt`, the client
- `lt-server`, the server
- `localtunnel`, a library with both

It speaks the original protocol, so `lt` works with existing servers, including the public
localtunnel.me, and `lt-server` works with the Node.js client.

## Install

Every [release](https://github.com/mrh-jishan/localtunnel-rs/releases) has standalone binaries:

| Platform | Archive |
| --- | --- |
| macOS, Apple silicon | `aarch64-apple-darwin` |
| macOS, Intel | `x86_64-apple-darwin` |
| Windows, x64 | `x86_64-pc-windows-msvc` |
| Windows, ARM | `aarch64-pc-windows-msvc` |
| Linux, x64 | `x86_64-unknown-linux-musl` |
| Linux, 32-bit x86 | `i686-unknown-linux-musl` |
| Linux, ARM64: Raspberry Pi 3 and later with a 64-bit OS | `aarch64-unknown-linux-musl` |
| Linux, ARMv7: Raspberry Pi 2 and later with a 32-bit OS | `armv7-unknown-linux-musleabihf` |
| Linux, ARMv6: Raspberry Pi 1, Zero and Zero W | `arm-unknown-linux-musleabihf` |
| Linux, RISC-V 64 | `riscv64gc-unknown-linux-musl` |

The Linux binaries are static and run on any distribution. To reach a tunnel server over HTTPS,
the system needs CA certificates (package `ca-certificates`).

To build from source, with Rust 1.88 or later and a C compiler:

```
cargo install --git https://github.com/mrh-jishan/localtunnel-rs
```

## Client

```
lt --port 8000
```

This prints a public URL that stays active for as long as `lt` runs. You can restart your local
server at any time: requests are held until it is back.

| Option | Description |
| --- | --- |
| `-p`, `--port` | Local port to expose (required) |
| `-h`, `--host` | Tunnel server, `https://localtunnel.me` by default |
| `-s`, `--subdomain` | Request this subdomain |
| `-l`, `--local-host` | Forward to this host instead of `localhost`, and set the `Host` header to it |
| `--local-https` | The local server uses HTTPS |
| `--local-ca` | Certificates to trust for it, instead of those of the system |
| `--local-cert`, `--local-key` | Client certificate to present to it |
| `--allow-invalid-cert` | Do not check its certificate |
| `-o`, `--open` | Open the URL in your browser |
| `--print-requests` | Log requests |

Options can also be set in the environment, for example `PORT=3000 lt`. Set `RUST_LOG=debug` for
detailed logs.

## Server

You need:

- DNS entries for `example.com` and `*.example.com` that point to the server
- incoming TCP connections allowed on **all unprivileged ports**. Each tunnel listens on a port
  picked by the operating system, so an HTTP-only proxy in front is not enough.

```
lt-server --port 3000
lt --host http://example.com:3000 --port 8000
```

| Option | Description |
| --- | --- |
| `-p`, `--port` | Port for visitors and registrations, 80 by default |
| `--address` | Address to bind that port to, `0.0.0.0` by default |
| `--domain` | Base domain. Required if it is a subdomain itself, like `lt.example.com` |
| `--secure` | Hand out `https` URLs, if a proxy in front terminates TLS |
| `--max-sockets` | Connections per tunnel, 10 by default |
| `--landing-page` | Where to redirect visitors of the base domain |

There is no authentication: anyone who can reach the server can create tunnels.

With Docker:

```
docker build -t lt-server .
docker run -d --restart always --net host lt-server --port 3000
```

### HTTP API

| Request | Response |
| --- | --- |
| `GET /?new` | Creates a tunnel with a random name |
| `GET /<name>` | Creates a tunnel with this name, or a random one if it is taken |
| `GET /api/status` | `{"tunnels": 1}` |
| `GET /api/tunnels/<name>/status` | `{"connected_sockets": 10}` |

## Library

```rust
use localtunnel::client::{Event, Options};

let mut tunnel = Options::new(3000).subdomain("my-app").open().await?;
println!("your url is: {}", tunnel.url());

while let Some(event) = tunnel.next_event().await {
    if let Event::Request(request) = event {
        println!("{} {}", request.method, request.path);
    }
}
```

`localtunnel::server::Config` does the same for the server.

## Differences from the original

Client:

- Binary request bodies are not corrupted when `--local-host` is used.
- `--local-host` applies to every request on a reused connection, not just the first.
- Lost connections are always replaced. The original could run out of them after errors.
- A rejected subdomain is reported instead of being retried forever.
- `--local-https` works without a client certificate.
- The local server is contacted only once a request arrives, not in advance.

Server:

- `--max-sockets` is enforced. The original always allowed 10.
- Visitors get a 502 or 504 error when a tunnel fails, rather than no answer.
- Tunnels are created by `GET` only.
- With `--domain`, only hosts below that domain are looked up as tunnels.
- `/api/status` has no Node.js memory statistics.

## Development

```
cargo test
cargo clippy --all-targets
```

Pushing a tag such as `v0.1.0` builds all platforms and publishes a release.

## License

MIT, like the original by Roman Shtylman and contributors. See [LICENSE](LICENSE).
