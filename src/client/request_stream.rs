//! Just enough HTTP/1.1 to find request heads in a byte stream.
//!
//! The tunnel server reuses connections, so heads have to be located by following message
//! framing. Everything but the `Host` value is passed on byte for byte.

const MAX_HEAD: usize = 64 * 1024;
const MAX_CHUNK_LINE: usize = 4 * 1024;

/// Basic information about a request that passed through the tunnel.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RequestInfo {
    pub method: String,
    pub path: String,
}

enum State {
    /// Collecting a request head in `held`.
    Head,
    /// This many body bytes are left.
    Body(u64),
    /// Collecting a chunk size line in `held`.
    ChunkSize,
    /// This many bytes of chunk are left, including the trailing line break.
    ChunkData(u64),
    /// Collecting a trailer line in `held`.
    Trailer,
    /// Upgraded or not understood: hands off.
    Raw,
}

pub(crate) struct RequestStream<'a> {
    host: Option<&'a str>,
    state: State,
    held: Vec<u8>,
}

impl<'a> RequestStream<'a> {
    pub fn new(host: Option<&'a str>) -> Self {
        Self {
            host,
            state: State::Head,
            held: Vec::new(),
        }
    }

    /// Process `input`, appending what should be forwarded to `out`.
    pub fn feed(
        &mut self,
        mut input: &[u8],
        out: &mut Vec<u8>,
        mut on_request: impl FnMut(RequestInfo),
    ) {
        while !input.is_empty() {
            match self.state {
                State::Raw => {
                    out.extend_from_slice(input);
                    return;
                }
                State::Body(left) => {
                    let left = pass(&mut input, left, out);
                    self.state = if left == 0 {
                        State::Head
                    } else {
                        State::Body(left)
                    };
                }
                State::ChunkData(left) => {
                    let left = pass(&mut input, left, out);
                    self.state = if left == 0 {
                        State::ChunkSize
                    } else {
                        State::ChunkData(left)
                    };
                }
                State::Head => {
                    if !self.take_line(&mut input, MAX_HEAD, out) {
                        continue;
                    }
                    if self.held == b"\r\n" || self.held == b"\n" {
                        // Stray blank line before a request.
                        out.append(&mut self.held);
                    } else if self.held.ends_with(b"\r\n\r\n") || self.held.ends_with(b"\n\n") {
                        self.state = match parse_head(&self.held, self.host, out) {
                            Some((request, next)) => {
                                on_request(request);
                                next
                            }
                            None => {
                                out.extend_from_slice(&self.held);
                                State::Raw
                            }
                        };
                        self.held.clear();
                    }
                }
                State::ChunkSize => {
                    if !self.take_line(&mut input, MAX_CHUNK_LINE, out) {
                        continue;
                    }
                    self.state = match chunk_size(&self.held) {
                        Some(0) => State::Trailer,
                        Some(size) => size.checked_add(2).map_or(State::Raw, State::ChunkData),
                        None => State::Raw,
                    };
                    out.append(&mut self.held);
                }
                State::Trailer => {
                    if !self.take_line(&mut input, MAX_HEAD, out) {
                        continue;
                    }
                    if self.held == b"\r\n" || self.held == b"\n" {
                        self.state = State::Head;
                    }
                    out.append(&mut self.held);
                }
            }
        }
    }

    /// Release whatever is still held back when the stream ends.
    pub fn finish(&mut self, out: &mut Vec<u8>) {
        out.append(&mut self.held);
    }

    /// Move input to `held` up to and including a line break. Returns whether one was found.
    /// Gives up on the stream when more than `limit` bytes would be held.
    fn take_line(&mut self, input: &mut &[u8], limit: usize, out: &mut Vec<u8>) -> bool {
        let newline = input.iter().position(|&byte| byte == b'\n');
        let (line, rest) = input.split_at(newline.map_or(input.len(), |at| at + 1));
        self.held.extend_from_slice(line);
        *input = rest;
        if self.held.len() > limit {
            out.append(&mut self.held);
            self.state = State::Raw;
            return false;
        }
        newline.is_some()
    }
}

/// Copy up to `left` bytes from `input` to `out`. Returns how many are still missing.
fn pass(input: &mut &[u8], left: u64, out: &mut Vec<u8>) -> u64 {
    let count = usize::try_from(left).map_or(input.len(), |left| left.min(input.len()));
    let (now, rest) = input.split_at(count);
    out.extend_from_slice(now);
    *input = rest;
    left - count as u64
}

fn chunk_size(line: &[u8]) -> Option<u64> {
    let size = std::str::from_utf8(line).ok()?.split(';').next()?.trim();
    // from_str_radix would also accept a sign.
    if !size.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    u64::from_str_radix(size, 16).ok()
}

/// Write the head to `out` with `Host` replaced, and work out what follows it.
/// Returns `None`, with `out` untouched, if this is not a valid request.
fn parse_head(head: &[u8], host: Option<&str>, out: &mut Vec<u8>) -> Option<(RequestInfo, State)> {
    let mut lines = head.split_inclusive(|&byte| byte == b'\n');
    let request_line = lines.next()?;
    let mut parts = std::str::from_utf8(request_line).ok()?.split_whitespace();
    let request = RequestInfo {
        method: parts.next()?.to_owned(),
        path: parts.next()?.to_owned(),
    };
    if !parts.next()?.starts_with("HTTP/1.") {
        return None;
    }

    let mut rewritten = Vec::with_capacity(head.len() + host.map_or(0, str::len));
    rewritten.extend_from_slice(request_line);
    let mut length = 0;
    let mut chunked = false;
    let mut upgrade = request.method == "CONNECT";

    for line in lines {
        let Some(colon) = line.iter().position(|&byte| byte == b':') else {
            rewritten.extend_from_slice(line);
            continue;
        };
        let (name, value) = (&line[..colon], line[colon + 1..].trim_ascii());
        if name.eq_ignore_ascii_case(b"host")
            && let Some(host) = host
        {
            rewritten.extend_from_slice(name);
            rewritten.extend_from_slice(b": ");
            rewritten.extend_from_slice(host.as_bytes());
            rewritten.extend_from_slice(b"\r\n");
            continue;
        }
        if name.eq_ignore_ascii_case(b"content-length") {
            length = std::str::from_utf8(value).ok()?.parse().ok()?;
        } else if name.eq_ignore_ascii_case(b"transfer-encoding") {
            chunked = value.to_ascii_lowercase().ends_with(b"chunked");
        } else if name.eq_ignore_ascii_case(b"upgrade") {
            upgrade = true;
        }
        rewritten.extend_from_slice(line);
    }

    out.append(&mut rewritten);
    let next = if upgrade {
        State::Raw
    } else if chunked {
        State::ChunkSize
    } else if length > 0 {
        State::Body(length)
    } else {
        State::Head
    };
    Some((request, next))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Feed `input` in pieces of `step` bytes.
    fn run(input: &[u8], host: Option<&str>, step: usize) -> (Vec<u8>, Vec<String>) {
        let mut stream = RequestStream::new(host);
        let (mut out, mut seen) = (Vec::new(), Vec::new());
        for piece in input.chunks(step) {
            stream.feed(piece, &mut out, |r| {
                seen.push(format!("{} {}", r.method, r.path))
            });
        }
        stream.finish(&mut out);
        (out, seen)
    }

    /// The result must not depend on how the stream is split into reads.
    fn check(input: &[u8], expected: &[u8], requests: &[&str]) {
        for step in 1..=input.len() {
            let (out, seen) = run(input, Some("dev.test"), step);
            assert_eq!(
                String::from_utf8_lossy(&out),
                String::from_utf8_lossy(expected),
                "step {step}"
            );
            assert_eq!(out, expected);
            assert_eq!(seen, requests, "step {step}");
            assert_eq!(run(input, None, step).0, input, "untouched, step {step}");
        }
    }

    #[test]
    fn rewrites_every_request_on_a_connection() {
        check(
            b"GET /a HTTP/1.1\r\nHost: x.lt.me\r\nA: b\r\n\r\nGET /b HTTP/1.1\r\nhost:y\r\n\r\n",
            b"GET /a HTTP/1.1\r\nHost: dev.test\r\nA: b\r\n\r\nGET /b HTTP/1.1\r\nhost: dev.test\r\n\r\n",
            &["GET /a", "GET /b"],
        );
    }

    #[test]
    fn leaves_bodies_alone() {
        check(
            b"POST /a HTTP/1.1\r\nHost: x\r\nContent-Length: 14\r\n\r\n\r\nHost: \xff\xfe\r\n\r\nGET /b HTTP/1.1\r\nHost: x\r\n\r\n",
            b"POST /a HTTP/1.1\r\nHost: dev.test\r\nContent-Length: 14\r\n\r\n\r\nHost: \xff\xfe\r\n\r\nGET /b HTTP/1.1\r\nHost: dev.test\r\n\r\n",
            &["POST /a", "GET /b"],
        );
    }

    #[test]
    fn follows_chunked_bodies() {
        check(
            b"POST /a HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\nB;e=1\r\n\r\nHost: x\r\n\r\n0\r\nT: 1\r\n\r\nGET /b HTTP/1.1\r\nHost: x\r\n\r\n",
            b"POST /a HTTP/1.1\r\nHost: dev.test\r\nTransfer-Encoding: chunked\r\n\r\nB;e=1\r\n\r\nHost: x\r\n\r\n0\r\nT: 1\r\n\r\nGET /b HTTP/1.1\r\nHost: dev.test\r\n\r\n",
            &["POST /a", "GET /b"],
        );
    }

    #[test]
    fn stops_parsing_after_an_upgrade() {
        check(
            b"GET /ws HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\n\r\nGET /no HTTP/1.1\r\nHost: x\r\n\r\n",
            b"GET /ws HTTP/1.1\r\nHost: dev.test\r\nUpgrade: websocket\r\n\r\nGET /no HTTP/1.1\r\nHost: x\r\n\r\n",
            &["GET /ws"],
        );
    }

    #[test]
    fn passes_through_what_it_does_not_understand() {
        for input in [
            &b"\x16\x03\x01 binary\r\n\r\nHost: x\r\n\r\n"[..],
            b"GET / HTTP/1.1\r\nHost: x\r\nContent-Length: nope\r\n\r\n",
            b"GET / HTTP/1.1\r\nHost: unfinished",
        ] {
            check(input, input, &[]);
        }
        let huge = vec![b'a'; MAX_HEAD * 2];
        assert_eq!(run(&huge, Some("h"), 1000).0, huge);
    }
}
