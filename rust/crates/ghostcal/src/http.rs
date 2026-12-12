//! Bounded HTTP/1.1 transport. One request per connection
//! (`Connection: close`), a fixed thread pool bound
//! (CONNECTIONS_MAX — excess connections are refused 503,
//! never queued), per-connection socket deadlines, and hard
//! caps on head and body sizes. Chunked transfer coding is
//! refused (501): DAV clients of record use Content-Length.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::{
    CONNECTION_DEADLINE_SECS, CONNECTIONS_MAX, HEADER_BYTES_MAX, HEADER_LINES_MAX,
    REQUEST_BYTES_MAX,
};

/// One parsed request.
#[derive(Clone, Debug)]
pub struct Request {
    /// Method token as sent (`GET`, `PROPFIND`, …).
    pub method: String,
    /// Percent-decoded path, no query.
    pub path: String,
    /// Header (name lower-cased, value trimmed) pairs.
    pub headers: Vec<(String, String)>,
    /// Request body (Content-Length bytes).
    pub body: Vec<u8>,
}

impl Request {
    /// First header value by case-insensitive name.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// One response.
#[derive(Clone, Debug)]
pub struct Response {
    /// HTTP status code.
    pub status: u16,
    /// Extra headers (Content-Length and Connection are
    /// added by the writer).
    pub headers: Vec<(String, String)>,
    /// Response body.
    pub body: Vec<u8>,
}

impl Response {
    /// A plain-text status response.
    #[must_use]
    pub fn text(status: u16, body: &str) -> Self {
        Self {
            status,
            headers: vec![("Content-Type".into(), "text/plain; charset=utf-8".into())],
            body: body.as_bytes().to_vec(),
        }
    }

    /// An empty-body status response.
    #[must_use]
    pub fn empty(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
        }
    }

    /// Set a header, replacing any existing one.
    pub fn set_header(&mut self, name: &str, value: &str) {
        self.headers.retain(|(n, _)| !n.eq_ignore_ascii_case(name));
        self.headers.push((name.to_string(), value.to_string()));
    }
}

/// Reason phrase for the statuses this service emits.
#[must_use]
pub fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        204 => "No Content",
        207 => "Multi-Status",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Content Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        507 => "Insufficient Storage",
        _ => "Status",
    }
}

/// Whether an address may be bound: loopback, RFC 1918,
/// IPv6 ULA, or link-local only. A public bind is refused
/// by construction (the design of record).
#[must_use]
pub fn is_private_bind(ip: &std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local()
        }
    }
}

/// Serve until the listener fails. `handler` is called once
/// per connection with the parsed request.
///
/// # Errors
/// Returns the accept error text if the listener dies.
pub fn serve<F>(listener: TcpListener, handler: F) -> Result<(), String>
where
    F: Fn(&Request) -> Response + Send + Sync + 'static,
{
    let handler = Arc::new(handler);
    let active = Arc::new(AtomicUsize::new(0));
    loop {
        let (stream, _peer) = listener.accept().map_err(|e| e.to_string())?;
        if active.load(Ordering::SeqCst) >= CONNECTIONS_MAX {
            let mut stream = stream;
            let resp = Response::text(503, "connection bound reached\n");
            let _ = write_response(&mut stream, &resp);
            continue;
        }
        active.fetch_add(1, Ordering::SeqCst);
        let active = Arc::clone(&active);
        let handler = Arc::clone(&handler);
        std::thread::spawn(move || {
            let mut stream = stream;
            let _ = stream.set_read_timeout(Some(Duration::from_secs(CONNECTION_DEADLINE_SECS)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(CONNECTION_DEADLINE_SECS)));
            let response = match read_request(&mut stream) {
                Ok(request) => handler(&request),
                Err(response) => response,
            };
            let _ = write_response(&mut stream, &response);
            active.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

/// Read and parse one request. On any failure the returned
/// response is the refusal to send.
fn read_request(stream: &mut std::net::TcpStream) -> Result<Request, Response> {
    let mut buf: Vec<u8> = Vec::with_capacity(8192);
    let mut chunk = [0u8; 4096];
    let head_end;
    loop {
        if let Some(pos) = find_head_end(&buf) {
            head_end = pos;
            break;
        }
        if buf.len() > HEADER_BYTES_MAX {
            return Err(Response::text(431, "request head too large\n"));
        }
        match stream.read(&mut chunk) {
            Ok(0) => return Err(Response::empty(400)),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(_) => return Err(Response::empty(400)),
        }
    }
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("");
    if method.is_empty() || target.is_empty() {
        return Err(Response::text(400, "malformed request line\n"));
    }
    let mut headers = Vec::new();
    for line in lines {
        if headers.len() >= HEADER_LINES_MAX {
            return Err(Response::text(431, "too many headers\n"));
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(Response::text(400, "malformed header\n"));
        };
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
    }
    let request = Request {
        method,
        path: String::new(),
        headers,
        body: Vec::new(),
    };
    if request.header("transfer-encoding").is_some() {
        return Err(Response::text(501, "chunked transfer refused\n"));
    }
    let body_len = match request.header("content-length") {
        Some(raw) => {
            let n: usize = raw
                .parse()
                .map_err(|_| Response::text(400, "bad content-length\n"))?;
            if n > REQUEST_BYTES_MAX {
                return Err(Response::text(413, "request too large\n"));
            }
            n
        }
        None => 0,
    };
    let mut body = buf[head_end + 4..].to_vec();
    while body.len() < body_len {
        match stream.read(&mut chunk) {
            Ok(0) => return Err(Response::text(400, "body truncated\n")),
            Ok(n) => body.extend_from_slice(&chunk[..n]),
            Err(_) => return Err(Response::text(400, "body read failed\n")),
        }
    }
    body.truncate(body_len);
    let (path, _query) = target.split_once('?').map_or((target, ""), |(p, q)| (p, q));
    Ok(Request {
        path: percent_decode(path),
        body,
        ..request
    })
}

fn find_head_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Percent-decode a path; invalid sequences pass through
/// literally, `+` stays a plus (path semantics).
#[must_use]
pub fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = &raw[i + 1..i + 3];
            if let Ok(v) = u8::from_str_radix(hex, 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Serialise and send one response.
fn write_response(stream: &mut std::net::TcpStream, resp: &Response) -> std::io::Result<()> {
    let mut head = format!("HTTP/1.1 {} {}\r\n", resp.status, reason(resp.status));
    for (name, value) in &resp.headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str(&format!("Content-Length: {}\r\n", resp.body.len()));
    head.push_str("Connection: close\r\n\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(&resp.body)?;
    stream.flush()
}
