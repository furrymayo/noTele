//! A small, strict HTTP/1.1 server core (RFC 9112) for the control API:
//! request parsing with hard limits, response writing, keep-alive. One
//! thread per connection, blocking I/O with timeouts; no third-party crate.
//! The API is small (an operator panel and an app on a LAN), so a hand-sized
//! server with every byte in this file beats a framework whose version
//! policy and dependency tree the repo would have to carry (D-040).
//!
//! What is accepted: `GET`, `POST`, `PUT`, `DELETE`, `OPTIONS` request lines
//! with an origin-form target; headers up to [`MAX_HEADERS`]; a body given by
//! `Content-Length` up to [`MAX_BODY`]. `Transfer-Encoding` (chunked request
//! bodies) is refused with 411. Anything malformed is a 400 and the
//! connection closes.

use std::io::{self, BufRead, Write};

/// Longest request line and longest single header line, bytes.
pub const MAX_LINE: usize = 8 * 1024;
/// Most header fields in one request.
pub const MAX_HEADERS: usize = 64;
/// Largest request body, bytes (a show load or a source selection is a few
/// hundred bytes).
pub const MAX_BODY: usize = 1 << 20;

/// A parsed request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    /// The path without the query string, percent-decoded.
    pub path: String,
    /// `key=value` pairs of the query string, percent-decoded, in order.
    pub query: Vec<(String, String)>,
    /// Header names lower-cased; values trimmed.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    /// `true` when the client asked to close, or spoke HTTP/1.0 without
    /// keep-alive (we only parse 1.1, so: the `Connection: close` token).
    pub fn wants_close(&self) -> bool {
        self.header("connection")
            .map(|v| v.split(',').any(|t| t.trim().eq_ignore_ascii_case("close")))
            .unwrap_or(false)
    }

    /// The request is a WebSocket upgrade (RFC 6455 §4.2.1).
    pub fn is_websocket_upgrade(&self) -> bool {
        self.method == "GET"
            && self
                .header("upgrade")
                .map(|v| v.eq_ignore_ascii_case("websocket"))
                .unwrap_or(false)
            && self
                .header("connection")
                .map(|v| {
                    v.split(',')
                        .any(|t| t.trim().eq_ignore_ascii_case("upgrade"))
                })
                .unwrap_or(false)
    }
}

/// Why a request could not be read.
#[derive(Debug)]
pub enum HttpError {
    /// The client went away before a request started (not an error to log).
    Eof,
    /// Malformed request (400).
    Bad(&'static str),
    /// A body without `Content-Length` (411).
    LengthRequired,
    /// Body longer than [`MAX_BODY`] (413).
    TooLarge,
    /// Request-line or header line longer than [`MAX_LINE`] (431).
    HeaderTooLarge,
    /// Not HTTP/1.1 (505).
    Version,
    Io(io::Error),
}

impl HttpError {
    /// The response for this error; `None` for a clean EOF.
    pub fn response(&self) -> Option<Response> {
        let (code, msg) = match self {
            HttpError::Eof => return None,
            HttpError::Bad(m) => (400, *m),
            HttpError::LengthRequired => (411, "a body needs Content-Length"),
            HttpError::TooLarge => (413, "body too large"),
            HttpError::HeaderTooLarge => (431, "request line or header too long"),
            HttpError::Version => (505, "HTTP/1.1 only"),
            HttpError::Io(_) => (400, "connection error"),
        };
        Some(Response::json_error(code, "bad_request", msg, None))
    }
}

impl From<io::Error> for HttpError {
    fn from(e: io::Error) -> Self {
        HttpError::Io(e)
    }
}

/// A response to write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    /// Extra headers (`Content-Type` is set from the constructor).
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Response {
    pub fn new(status: u16, content_type: &str, body: Vec<u8>) -> Response {
        Response {
            status,
            headers: vec![("Content-Type".to_owned(), content_type.to_owned())],
            body,
        }
    }

    pub fn json(status: u16, value: &serde_json::Value) -> Response {
        let mut body = value.to_string().into_bytes();
        body.push(b'\n');
        Response::new(status, "application/json", body)
    }

    pub fn text(status: u16, s: &str) -> Response {
        Response::new(status, "text/plain; charset=utf-8", s.as_bytes().to_vec())
    }

    /// The API's one error shape: `{"error": {"code", "message", "where"}}`.
    pub fn json_error(status: u16, code: &str, message: &str, where_: Option<&str>) -> Response {
        let mut e = serde_json::json!({ "code": code, "message": message });
        if let Some(w) = where_ {
            e["where"] = serde_json::Value::String(w.to_owned());
        }
        Response::json(status, &serde_json::json!({ "error": e }))
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Response {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }
}

/// The reason phrases this server uses.
pub fn reason(status: u16) -> &'static str {
    match status {
        101 => "Switching Protocols",
        200 => "OK",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        411 => "Length Required",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        422 => "Unprocessable Content",
        426 => "Upgrade Required",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        503 => "Service Unavailable",
        505 => "HTTP Version Not Supported",
        _ => "Unknown",
    }
}

/// Reads one request. `Err(Eof)` when the peer closed between requests.
pub fn read_request<R: BufRead>(r: &mut R) -> Result<Request, HttpError> {
    let line = read_line(r)?;
    let line = match line {
        None => return Err(HttpError::Eof),
        // Tolerate one stray CRLF between requests (RFC 9112 §2.2).
        Some(l) if l.is_empty() => match read_line(r)? {
            None => return Err(HttpError::Eof),
            Some(l2) if l2.is_empty() => return Err(HttpError::Bad("request line")),
            Some(l2) => l2,
        },
        Some(l) => l,
    };
    let mut parts = line.split(' ');
    let method = parts.next().unwrap_or("").to_owned();
    let target = parts.next().ok_or(HttpError::Bad("request line"))?;
    let version = parts.next().ok_or(HttpError::Bad("request line"))?;
    if parts.next().is_some() {
        return Err(HttpError::Bad("request line"));
    }
    if !matches!(
        method.as_str(),
        "GET" | "POST" | "PUT" | "DELETE" | "OPTIONS" | "HEAD"
    ) {
        return Err(HttpError::Bad("method"));
    }
    if version != "HTTP/1.1" {
        return Err(HttpError::Version);
    }
    if !target.starts_with('/') {
        return Err(HttpError::Bad("target must be origin-form"));
    }
    let (raw_path, raw_query) = match target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (target, None),
    };
    let path = percent_decode(raw_path).ok_or(HttpError::Bad("path encoding"))?;
    if path.contains('\0') || path.split('/').any(|seg| seg == "..") {
        return Err(HttpError::Bad("path"));
    }
    let mut query = Vec::new();
    if let Some(q) = raw_query {
        for pair in q.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            query.push((
                percent_decode(k).ok_or(HttpError::Bad("query encoding"))?,
                percent_decode(v).ok_or(HttpError::Bad("query encoding"))?,
            ));
        }
    }
    let mut headers = Vec::new();
    loop {
        let h = read_line(r)?.ok_or(HttpError::Bad("headers ended early"))?;
        if h.is_empty() {
            break;
        }
        if headers.len() >= MAX_HEADERS {
            return Err(HttpError::HeaderTooLarge);
        }
        let (k, v) = h.split_once(':').ok_or(HttpError::Bad("header line"))?;
        if k.is_empty() || k.contains(' ') {
            return Err(HttpError::Bad("header name"));
        }
        headers.push((k.to_ascii_lowercase(), v.trim().to_owned()));
    }
    let mut req = Request {
        method,
        path,
        query,
        headers,
        body: Vec::new(),
    };
    if req.header("transfer-encoding").is_some() {
        return Err(HttpError::LengthRequired);
    }
    let len = match req.header("content-length") {
        None => 0,
        Some(v) => v
            .parse::<usize>()
            .map_err(|_| HttpError::Bad("Content-Length"))?,
    };
    if len > MAX_BODY {
        return Err(HttpError::TooLarge);
    }
    if len > 0 {
        let mut body = vec![0u8; len];
        r.read_exact(&mut body)?;
        req.body = body;
    }
    Ok(req)
}

/// One CRLF-terminated line without its terminator; `None` at EOF before any
/// byte. Longer than [`MAX_LINE`] is an error.
fn read_line<R: BufRead>(r: &mut R) -> Result<Option<String>, HttpError> {
    let mut buf = Vec::new();
    loop {
        let available = r.fill_buf()?;
        if available.is_empty() {
            if buf.is_empty() {
                return Ok(None);
            }
            return Err(HttpError::Bad("line ended early"));
        }
        let take = match available.iter().position(|b| *b == b'\n') {
            Some(i) => i + 1,
            None => available.len(),
        };
        if buf.len() + take > MAX_LINE + 2 {
            return Err(HttpError::HeaderTooLarge);
        }
        buf.extend_from_slice(&available[..take]);
        let done = buf.last() == Some(&b'\n');
        r.consume(take);
        if done {
            break;
        }
    }
    buf.pop();
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    String::from_utf8(buf)
        .map(Some)
        .map_err(|_| HttpError::Bad("line is not UTF-8"))
}

/// Percent-decoding; `None` on a bad escape or non-UTF-8 result.
pub fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let h = b.get(i + 1..i + 3)?;
            let v = u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()?;
            out.push(v);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Writes a response. `close` adds `Connection: close`.
pub fn write_response<W: Write>(w: &mut W, resp: &Response, close: bool) -> io::Result<()> {
    let mut head = format!("HTTP/1.1 {} {}\r\n", resp.status, reason(resp.status));
    for (k, v) in &resp.headers {
        head.push_str(k);
        head.push_str(": ");
        head.push_str(v);
        head.push_str("\r\n");
    }
    if resp.status != 101 {
        head.push_str(&format!("Content-Length: {}\r\n", resp.body.len()));
        head.push_str("Cache-Control: no-store\r\n");
    }
    head.push_str(if close {
        "Connection: close\r\n"
    } else if resp.status == 101 {
        ""
    } else {
        "Connection: keep-alive\r\n"
    });
    head.push_str("\r\n");
    w.write_all(head.as_bytes())?;
    w.write_all(&resp.body)?;
    w.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn parse(s: &str) -> Result<Request, HttpError> {
        read_request(&mut Cursor::new(s.as_bytes()))
    }

    #[test]
    fn parses_a_post_with_body_and_query() {
        let r = parse(
            "POST /api/v1/graphics/1001/take?x=1&y=a%20b HTTP/1.1\r\nHost: h\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}",
        )
        .unwrap();
        assert_eq!(r.method, "POST");
        assert_eq!(r.path, "/api/v1/graphics/1001/take");
        assert_eq!(
            r.query,
            vec![
                ("x".to_owned(), "1".to_owned()),
                ("y".to_owned(), "a b".to_owned())
            ]
        );
        assert_eq!(r.header("content-type"), Some("application/json"));
        assert_eq!(r.body, b"{}");
        assert!(!r.wants_close());
    }

    #[test]
    fn refuses_what_it_does_not_speak() {
        assert!(matches!(
            parse("GET / HTTP/1.0\r\n\r\n"),
            Err(HttpError::Version)
        ));
        assert!(matches!(
            parse("BREW / HTTP/1.1\r\n\r\n"),
            Err(HttpError::Bad("method"))
        ));
        assert!(matches!(
            parse("GET /../x HTTP/1.1\r\n\r\n"),
            Err(HttpError::Bad("path"))
        ));
        assert!(matches!(
            parse("POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n"),
            Err(HttpError::LengthRequired)
        ));
        assert!(matches!(
            parse("POST / HTTP/1.1\r\nContent-Length: 99999999\r\n\r\n"),
            Err(HttpError::TooLarge)
        ));
        assert!(matches!(
            parse("GET / HTTP/1.1\r\nBad header\r\n\r\n"),
            Err(HttpError::Bad("header line"))
        ));
        let long = format!("GET /{} HTTP/1.1\r\n\r\n", "a".repeat(MAX_LINE + 10));
        assert!(matches!(parse(&long), Err(HttpError::HeaderTooLarge)));
        assert!(matches!(parse(""), Err(HttpError::Eof)));
        assert!(matches!(
            parse("GET / HTTP/1.1\r\nHost: h\r\n"),
            Err(HttpError::Bad("headers ended early"))
        ));
        assert!(matches!(
            parse("GET /%zz HTTP/1.1\r\n\r\n"),
            Err(HttpError::Bad("path encoding"))
        ));
    }

    #[test]
    fn two_requests_on_one_connection() {
        let mut c = Cursor::new(
            b"GET /a HTTP/1.1\r\n\r\nGET /b HTTP/1.1\r\nConnection: close\r\n\r\n".to_vec(),
        );
        assert_eq!(read_request(&mut c).unwrap().path, "/a");
        let b = read_request(&mut c).unwrap();
        assert_eq!(b.path, "/b");
        assert!(b.wants_close());
        assert!(matches!(read_request(&mut c), Err(HttpError::Eof)));
    }

    #[test]
    fn websocket_upgrade_is_recognised() {
        let r = parse(
            "GET /api/v1/events HTTP/1.1\r\nUpgrade: websocket\r\nConnection: keep-alive, Upgrade\r\nSec-WebSocket-Key: x\r\nSec-WebSocket-Version: 13\r\n\r\n",
        )
        .unwrap();
        assert!(r.is_websocket_upgrade());
        assert!(
            !parse("GET / HTTP/1.1\r\n\r\n")
                .unwrap()
                .is_websocket_upgrade()
        );
    }

    #[test]
    fn writes_a_response() {
        let mut out = Vec::new();
        write_response(
            &mut out,
            &Response::json(200, &serde_json::json!({"a": 1})),
            false,
        )
        .unwrap();
        let s = String::from_utf8(out).unwrap();
        assert!(s.starts_with("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n"));
        assert!(s.contains("Content-Length: 8\r\n"));
        assert!(s.contains("Connection: keep-alive\r\n\r\n{\"a\":1}\n"));
        let mut out = Vec::new();
        write_response(&mut out, &Response::text(404, "no"), true).unwrap();
        assert!(
            String::from_utf8(out)
                .unwrap()
                .contains("Connection: close")
        );
        let e = Response::json_error(422, "show_refused", "m", Some("f:1:2"));
        let v: serde_json::Value = serde_json::from_slice(&e.body).unwrap();
        assert_eq!(v["error"]["where"], "f:1:2");
    }
}
