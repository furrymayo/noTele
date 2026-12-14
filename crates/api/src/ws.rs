//! WebSocket framing, server side (RFC 6455 §5), for `GET /api/v1/events`.
//! Text frames carry JSON events; the server answers pings, honours close,
//! and accepts fragmented client messages up to [`MAX_MESSAGE`]. Client
//! frames must be masked (§5.1); server frames are never masked. No
//! extensions, no subprotocols.

use std::io::{self, Read, Write};

use crate::digest::websocket_accept;
use crate::http::{Request, Response};

/// Largest client message accepted (the client only sends pings and a close).
pub const MAX_MESSAGE: usize = 64 * 1024;

/// A received message, defragmented.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Incoming {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    /// Status code (if any) and reason.
    Close(Option<u16>, String),
}

/// Why a frame could not be read.
#[derive(Debug)]
pub enum WsError {
    /// Peer closed the TCP connection.
    Eof,
    /// A protocol violation; the caller closes with 1002.
    Protocol(&'static str),
    /// Message longer than [`MAX_MESSAGE`]; the caller closes with 1009.
    TooLarge,
    /// A read timeout: no frame arrived (callers poll their event queue).
    Timeout,
    Io(io::Error),
}

impl From<io::Error> for WsError {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::UnexpectedEof => WsError::Eof,
            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut => WsError::Timeout,
            _ => WsError::Io(e),
        }
    }
}

/// The 101 response for a valid upgrade request, or the 4xx that refuses it.
pub fn handshake_response(req: &Request) -> Response {
    if !req.is_websocket_upgrade() {
        return Response::json_error(
            426,
            "upgrade_required",
            "this endpoint is a WebSocket: send Upgrade: websocket",
            None,
        )
        .with_header("Upgrade", "websocket");
    }
    if req.header("sec-websocket-version") != Some("13") {
        return Response::json_error(400, "bad_request", "Sec-WebSocket-Version must be 13", None)
            .with_header("Sec-WebSocket-Version", "13");
    }
    let Some(key) = req.header("sec-websocket-key") else {
        return Response::json_error(400, "bad_request", "Sec-WebSocket-Key missing", None);
    };
    // The key is 16 bytes base64-encoded: 24 characters (§4.2.1 item 5).
    if key.trim().len() != 24 {
        return Response::json_error(400, "bad_request", "Sec-WebSocket-Key malformed", None);
    }
    Response {
        status: 101,
        headers: vec![
            ("Upgrade".to_owned(), "websocket".to_owned()),
            ("Connection".to_owned(), "Upgrade".to_owned()),
            ("Sec-WebSocket-Accept".to_owned(), websocket_accept(key)),
        ],
        body: Vec::new(),
    }
}

/// Writes one unmasked server frame.
pub fn write_frame<W: Write>(w: &mut W, opcode: u8, payload: &[u8]) -> io::Result<()> {
    let mut head = Vec::with_capacity(10);
    head.push(0x80 | (opcode & 0x0f));
    let n = payload.len();
    if n < 126 {
        head.push(n as u8);
    } else if n <= 0xffff {
        head.push(126);
        head.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        head.push(127);
        head.extend_from_slice(&(n as u64).to_be_bytes());
    }
    w.write_all(&head)?;
    w.write_all(payload)?;
    w.flush()
}

pub fn write_text<W: Write>(w: &mut W, s: &str) -> io::Result<()> {
    write_frame(w, 0x1, s.as_bytes())
}

pub fn write_pong<W: Write>(w: &mut W, payload: &[u8]) -> io::Result<()> {
    write_frame(w, 0xA, payload)
}

/// Writes a close frame with `code` and `reason`.
pub fn write_close<W: Write>(w: &mut W, code: u16, reason: &str) -> io::Result<()> {
    let mut p = code.to_be_bytes().to_vec();
    p.extend_from_slice(reason.as_bytes());
    write_frame(w, 0x8, &p)
}

/// Reads messages, defragmenting continuation frames (RFC 6455 §5.4).
/// Control frames that arrive between fragments are returned at once; the
/// partial message is kept for the next call. On `Timeout` nothing was
/// consumed only if the timeout hit before the first byte of a frame; a
/// timeout mid-frame is a protocol loss and the caller closes (the one
/// client we expect never stalls mid-frame).
#[derive(Debug, Default)]
pub struct MessageReader {
    assembled: Vec<u8>,
    first_opcode: Option<u8>,
}

impl MessageReader {
    pub fn new() -> MessageReader {
        MessageReader::default()
    }

    /// Reads frames until one message (or control frame) is complete.
    pub fn read<R: Read>(&mut self, r: &mut R) -> Result<Incoming, WsError> {
        loop {
            if let Some(m) = self.read_frame(r)? {
                return Ok(m);
            }
        }
    }

    /// One frame; `Ok(None)` when it was a non-final fragment.
    fn read_frame<R: Read>(&mut self, r: &mut R) -> Result<Option<Incoming>, WsError> {
        let assembled = &mut self.assembled;
        let first_opcode = &mut self.first_opcode;
        let mut h = [0u8; 2];
        r.read_exact(&mut h)?;
        let fin = h[0] & 0x80 != 0;
        if h[0] & 0x70 != 0 {
            return Err(WsError::Protocol("reserved bits set"));
        }
        let opcode = h[0] & 0x0f;
        let masked = h[1] & 0x80 != 0;
        let mut len = usize::from(h[1] & 0x7f);
        if len == 126 {
            let mut b = [0u8; 2];
            r.read_exact(&mut b)?;
            len = usize::from(u16::from_be_bytes(b));
        } else if len == 127 {
            let mut b = [0u8; 8];
            r.read_exact(&mut b)?;
            let n = u64::from_be_bytes(b);
            if n > MAX_MESSAGE as u64 {
                return Err(WsError::TooLarge);
            }
            len = n as usize;
        }
        if !masked {
            return Err(WsError::Protocol("client frame not masked"));
        }
        if len > MAX_MESSAGE || assembled.len() + len > MAX_MESSAGE {
            return Err(WsError::TooLarge);
        }
        let mut mask = [0u8; 4];
        r.read_exact(&mut mask)?;
        let mut payload = vec![0u8; len];
        r.read_exact(&mut payload)?;
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
        match opcode {
            0x8 => {
                if payload.len() == 1 {
                    return Err(WsError::Protocol("close payload of one byte"));
                }
                let code =
                    (payload.len() >= 2).then(|| u16::from_be_bytes([payload[0], payload[1]]));
                let reason = String::from_utf8(payload.get(2..).unwrap_or(&[]).to_vec())
                    .map_err(|_| WsError::Protocol("close reason not UTF-8"))?;
                return Ok(Some(Incoming::Close(code, reason)));
            }
            0x9 => return Ok(Some(Incoming::Ping(payload))),
            0xA => return Ok(Some(Incoming::Pong(payload))),
            0x1 | 0x2 => {
                if first_opcode.is_some() {
                    return Err(WsError::Protocol("new message inside a fragmented one"));
                }
                *first_opcode = Some(opcode);
                *assembled = payload;
            }
            0x0 => {
                if first_opcode.is_none() {
                    return Err(WsError::Protocol("continuation without a start"));
                }
                assembled.extend_from_slice(&payload);
            }
            _ => return Err(WsError::Protocol("unknown opcode")),
        }
        if !fin {
            return Ok(None);
        }
        let data = std::mem::take(assembled);
        let kind = first_opcode.take();
        Ok(Some(match kind {
            Some(0x1) => Incoming::Text(
                String::from_utf8(data).map_err(|_| WsError::Protocol("text not UTF-8"))?,
            ),
            _ => Incoming::Binary(data),
        }))
    }
}

/// One message from a fresh reader (no fragments pending).
pub fn read_message<R: Read>(r: &mut R) -> Result<Incoming, WsError> {
    MessageReader::new().read(r)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// Builds a masked client frame.
    pub(crate) fn client_frame(fin: bool, opcode: u8, payload: &[u8]) -> Vec<u8> {
        let mask = [0x37, 0xfa, 0x21, 0x3d];
        let mut f = vec![(if fin { 0x80 } else { 0 }) | opcode];
        let n = payload.len();
        if n < 126 {
            f.push(0x80 | n as u8);
        } else if n <= 0xffff {
            f.push(0x80 | 126);
            f.extend_from_slice(&(n as u16).to_be_bytes());
        } else {
            f.push(0x80 | 127);
            f.extend_from_slice(&(n as u64).to_be_bytes());
        }
        f.extend_from_slice(&mask);
        f.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i % 4]));
        f
    }

    /// RFC 6455 §5.7 examples.
    #[test]
    fn rfc_examples() {
        // A single-frame masked text message "Hello".
        let bytes = [
            0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58,
        ];
        assert_eq!(
            read_message(&mut Cursor::new(&bytes[..])).unwrap(),
            Incoming::Text("Hello".to_owned())
        );
        // The unmasked server frame for "Hello".
        let mut out = Vec::new();
        write_text(&mut out, "Hello").unwrap();
        assert_eq!(out, [0x81, 0x05, 0x48, 0x65, 0x6c, 0x6c, 0x6f]);
        // 256 and 65536 byte payloads use the extended lengths.
        let mut out = Vec::new();
        write_frame(&mut out, 0x2, &[0u8; 256]).unwrap();
        assert_eq!(&out[..4], &[0x82, 0x7E, 0x01, 0x00]);
        let mut out = Vec::new();
        write_frame(&mut out, 0x2, &[0u8; 65536]).unwrap();
        assert_eq!(&out[..10], &[0x82, 0x7F, 0, 0, 0, 0, 0, 1, 0, 0]);
    }

    #[test]
    fn fragments_pings_and_close() {
        let mut bytes = client_frame(false, 0x1, b"Hel");
        bytes.extend(client_frame(true, 0x9, b"p"));
        bytes.extend(client_frame(true, 0x0, b"lo"));
        let mut close = 1000u16.to_be_bytes().to_vec();
        close.extend_from_slice(b"bye");
        bytes.extend(client_frame(true, 0x8, &close));
        let mut c = Cursor::new(bytes);
        let mut reader = MessageReader::new();
        // A control frame between fragments comes out first; the message
        // completes on the next call (RFC 6455 §5.4).
        assert_eq!(reader.read(&mut c).unwrap(), Incoming::Ping(b"p".to_vec()));
        assert_eq!(
            reader.read(&mut c).unwrap(),
            Incoming::Text("Hello".to_owned())
        );
        assert_eq!(
            reader.read(&mut c).unwrap(),
            Incoming::Close(Some(1000), "bye".to_owned())
        );
        // A continuation with nothing pending is a protocol error.
        assert!(matches!(
            read_message(&mut Cursor::new(client_frame(true, 0x0, b"x"))),
            Err(WsError::Protocol("continuation without a start"))
        ));
        let mut c = Cursor::new(
            [
                client_frame(false, 0x1, b"Hel"),
                client_frame(true, 0x0, b"lo"),
            ]
            .concat(),
        );
        assert_eq!(
            read_message(&mut c).unwrap(),
            Incoming::Text("Hello".to_owned())
        );
        let mut c = Cursor::new(client_frame(true, 0x8, &close));
        assert_eq!(
            read_message(&mut c).unwrap(),
            Incoming::Close(Some(1000), "bye".to_owned())
        );
        assert!(matches!(
            read_message(&mut Cursor::new(Vec::<u8>::new())),
            Err(WsError::Eof)
        ));
    }

    #[test]
    fn refusals() {
        // Unmasked client frame.
        assert!(matches!(
            read_message(&mut Cursor::new([0x81, 0x01, 0x41])),
            Err(WsError::Protocol("client frame not masked"))
        ));
        // Reserved bit.
        assert!(matches!(
            read_message(&mut Cursor::new(client_frame(true, 0x41, b""))),
            Err(WsError::Protocol("reserved bits set"))
        ));
        // Too large.
        let mut big = vec![0x82, 0x80 | 127];
        big.extend_from_slice(&((MAX_MESSAGE as u64) + 1).to_be_bytes());
        assert!(matches!(
            read_message(&mut Cursor::new(big)),
            Err(WsError::TooLarge)
        ));
        assert!(matches!(
            read_message(&mut Cursor::new(client_frame(true, 0x3, b""))),
            Err(WsError::Protocol("unknown opcode"))
        ));
        assert!(matches!(
            read_message(&mut Cursor::new(client_frame(true, 0x1, &[0xff, 0xfe]))),
            Err(WsError::Protocol("text not UTF-8"))
        ));
    }

    #[test]
    fn handshake() {
        let req = Request {
            method: "GET".into(),
            path: "/api/v1/events".into(),
            query: vec![],
            headers: vec![
                ("upgrade".into(), "websocket".into()),
                ("connection".into(), "Upgrade".into()),
                (
                    "sec-websocket-key".into(),
                    "dGhlIHNhbXBsZSBub25jZQ==".into(),
                ),
                ("sec-websocket-version".into(), "13".into()),
            ],
            body: vec![],
        };
        let r = handshake_response(&req);
        assert_eq!(r.status, 101);
        assert!(r.headers.contains(&(
            "Sec-WebSocket-Accept".to_owned(),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=".to_owned()
        )));
        let mut plain = req.clone();
        plain.headers.clear();
        assert_eq!(handshake_response(&plain).status, 426);
        let mut v = req.clone();
        v.headers[3].1 = "8".into();
        assert_eq!(handshake_response(&v).status, 400);
        let mut k = req;
        k.headers[2].1 = "short".into();
        assert_eq!(handshake_response(&k).status, 400);
    }
}
