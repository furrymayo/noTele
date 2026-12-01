//! Message channels (SPEC §13.3, §13.4): framed messages over Unix-domain
//! stream sockets, local to one machine.
//!
//! Framing (D-033): every message is a 12-byte header, then the payload.
//!
//! | offset | type | field |
//! |---|---|---|
//! | 0 | u32 | magic `"NTLM"` |
//! | 4 | u16 | `PROTOCOL_VERSION` (low 16 bits) |
//! | 6 | u16 | message kind ([`MsgKind`]) |
//! | 8 | u32 | payload length (at most [`MAX_PAYLOAD`]) |
//!
//! Payloads use the [`crate::wire`] format. A receiver that sees another
//! magic or version refuses the stream ([`Error::VersionMismatch`], §15 row
//! S2) and the caller drops the connection.
//!
//! **No producer waits for a consumer** (§13). The socket is non-blocking.
//! [`Conn::send`] writes what the socket takes now and keeps the rest of
//! that one message; a newer message of a kind the peer has not started to
//! receive **replaces** the queued one (newest wins per kind, §13.3), and
//! the replacement is counted. So a stalled or slow peer costs the sender a
//! bounded queue (at most one message per kind plus one partly written) and
//! never a wait. Call [`Conn::flush`] (or `send`) regularly to move queued
//! bytes.
//!
//! Why stream sockets and not `SOCK_SEQPACKET` (the SPEC's first choice):
//! macOS has no `SOCK_SEQPACKET` for Unix sockets, and the standard library's
//! `UnixStream` needs no `unsafe` code; the framing above restores message
//! boundaries and is checked on every message (D-033).

use crate::{Error, PROTOCOL_VERSION};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

/// `"NTLM"` little-endian.
pub const MSG_MAGIC: u32 = u32::from_le_bytes(*b"NTLM");
/// Header bytes before each payload.
pub const HEADER_LEN: usize = 12;
/// Largest payload accepted (a scene snapshot with its image list fits many
/// times over).
pub const MAX_PAYLOAD: usize = 16 << 20;

/// What a message is. Numbers are assigned here, once, so no two processes
/// ever disagree; the payload of each is defined by the card that first
/// sends it (SPEC §13.3, §13.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MsgKind(pub u16);

impl MsgKind {
    /// analysis -> render: `PoseEstimate` (newest wins). Payload: M4-03.
    pub const POSE_ESTIMATE: MsgKind = MsgKind(1);
    /// control -> render: `SceneSnapshot` (newest revision wins; resent on
    /// reconnect). Payload: M4-04 / M5-10.
    pub const SCENE_SNAPSHOT: MsgKind = MsgKind(2);
    /// control -> render: `GateThresholds`. Payload: M4-04 / M5-10.
    pub const GATE_THRESHOLDS: MsgKind = MsgKind(3);
    /// control -> render: `KeyerPreset`. Payload: M4-04 / M5-10.
    pub const KEYER_PRESET: MsgKind = MsgKind(4);
    /// render -> control: gate states and `GraphicConfidence`, on change and
    /// at 10 Hz. Payload: M4-04.
    pub const GATE_STATUS: MsgKind = MsgKind(5);
    /// video core -> control: counters, signal and reference status, 10 Hz.
    /// Payload: M4-02.
    pub const VIDEO_COUNTERS: MsgKind = MsgKind(6);
    /// client -> video core, on its local control socket (§13.4): status,
    /// mix enable, mix disable, list sources, select source. Payload: M4-02,
    /// M4-07.
    pub const VCORE_REQUEST: MsgKind = MsgKind(16);
    /// video core -> client: the reply to one request. Payload: M4-02.
    pub const VCORE_REPLY: MsgKind = MsgKind(17);
}

/// One received message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Msg {
    pub kind: MsgKind,
    pub payload: Vec<u8>,
}

/// What [`Conn::send`] did with a message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sent {
    /// Handed to the socket (possibly partly; the rest goes on the next
    /// flush).
    Written,
    /// Queued behind earlier bytes.
    Queued,
    /// Queued, replacing an unsent message of the same kind.
    Superseded,
}

/// Counters of one connection (SPEC §17.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConnStats {
    pub sent: u64,
    pub superseded: u64,
    pub received: u64,
}

fn frame(kind: MsgKind, payload: &[u8]) -> Result<Vec<u8>, Error> {
    if payload.len() > MAX_PAYLOAD {
        return Err(Error::Protocol(format!(
            "payload of {} bytes above {MAX_PAYLOAD}",
            payload.len()
        )));
    }
    let mut f = Vec::with_capacity(HEADER_LEN + payload.len());
    f.extend_from_slice(&MSG_MAGIC.to_le_bytes());
    f.extend_from_slice(&(PROTOCOL_VERSION as u16).to_le_bytes());
    f.extend_from_slice(&kind.0.to_le_bytes());
    f.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    f.extend_from_slice(payload);
    Ok(f)
}

fn io_err(op: &'static str, e: io::Error) -> Error {
    match e.kind() {
        io::ErrorKind::BrokenPipe
        | io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::NotConnected => Error::Closed,
        _ => Error::Os {
            op,
            name: "message socket".into(),
            source: e,
        },
    }
}

/// One end of a message connection.
#[derive(Debug)]
pub struct Conn {
    stream: UnixStream,
    /// The message being written, and how much of it the socket took.
    partial: Vec<u8>,
    partial_pos: usize,
    /// Whole messages not started yet, at most one per kind, oldest first.
    pending: Vec<(MsgKind, Vec<u8>)>,
    inbuf: Vec<u8>,
    stats: ConnStats,
}

impl Conn {
    /// Connects to a listener at `path`.
    pub fn connect(path: &Path) -> Result<Conn, Error> {
        let s = UnixStream::connect(path).map_err(|e| {
            if e.kind() == io::ErrorKind::NotFound {
                Error::NotFound {
                    name: path.display().to_string(),
                }
            } else {
                io_err("connect", e)
            }
        })?;
        Conn::from_stream(s)
    }

    /// Wraps a connected stream (one end of `UnixStream::pair`, or an
    /// accepted one) and makes it non-blocking.
    pub fn from_stream(stream: UnixStream) -> Result<Conn, Error> {
        stream
            .set_nonblocking(true)
            .map_err(|e| io_err("set_nonblocking", e))?;
        Ok(Conn {
            stream,
            partial: Vec::new(),
            partial_pos: 0,
            pending: Vec::new(),
            inbuf: Vec::new(),
            stats: ConnStats::default(),
        })
    }

    /// A connected pair (tests, and a process talking to its own thread).
    pub fn pair() -> Result<(Conn, Conn), Error> {
        let (a, b) = UnixStream::pair().map_err(|e| io_err("socketpair", e))?;
        Ok((Conn::from_stream(a)?, Conn::from_stream(b)?))
    }

    pub fn stats(&self) -> ConnStats {
        self.stats
    }

    /// Messages waiting (queued whole, plus one partly written).
    pub fn queued(&self) -> usize {
        self.pending.len() + usize::from(self.partial_pos < self.partial.len())
    }

    /// Sends one message without waiting: newest wins per kind (module
    /// docs).
    pub fn send(&mut self, kind: MsgKind, payload: &[u8]) -> Result<Sent, Error> {
        let f = frame(kind, payload)?;
        self.flush()?;
        if self.queued() == 0 {
            self.partial = f;
            self.partial_pos = 0;
            self.stats.sent += 1;
            self.flush()?;
            return Ok(Sent::Written);
        }
        if let Some(slot) = self.pending.iter_mut().find(|(k, _)| *k == kind) {
            slot.1 = f;
            self.stats.superseded += 1;
            return Ok(Sent::Superseded);
        }
        self.pending.push((kind, f));
        Ok(Sent::Queued)
    }

    /// Moves queued bytes into the socket as far as it takes them now.
    pub fn flush(&mut self) -> Result<(), Error> {
        loop {
            while self.partial_pos < self.partial.len() {
                match self.stream.write(&self.partial[self.partial_pos..]) {
                    Ok(0) => return Err(Error::Closed),
                    Ok(n) => self.partial_pos += n,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(e) => return Err(io_err("write", e)),
                }
            }
            if self.pending.is_empty() {
                return Ok(());
            }
            let (_, f) = self.pending.remove(0);
            self.partial = f;
            self.partial_pos = 0;
            self.stats.sent += 1;
        }
    }

    /// Reads everything available now and appends complete messages to
    /// `out`, in order. Returns how many were added. `Err(Closed)` once the
    /// peer has closed and nothing is left; `Err(VersionMismatch)` or
    /// `Err(Protocol)` for a stream this build must not read (drop the
    /// connection).
    pub fn recv(&mut self, out: &mut Vec<Msg>) -> Result<usize, Error> {
        let mut eof = false;
        let mut chunk = [0u8; 64 * 1024];
        loop {
            match self.stream.read(&mut chunk) {
                Ok(0) => {
                    eof = true;
                    break;
                }
                Ok(n) => self.inbuf.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(io_err("read", e)),
            }
        }
        let mut pos = 0;
        let mut added = 0;
        while self.inbuf.len() - pos >= HEADER_LEN {
            let h = &self.inbuf[pos..pos + HEADER_LEN];
            let magic = u32::from_le_bytes([h[0], h[1], h[2], h[3]]);
            let version = u16::from_le_bytes([h[4], h[5]]);
            let kind = MsgKind(u16::from_le_bytes([h[6], h[7]]));
            let len = u32::from_le_bytes([h[8], h[9], h[10], h[11]]) as usize;
            if magic != MSG_MAGIC {
                return Err(Error::Protocol(format!("bad magic {magic:#010x}")));
            }
            if u32::from(version) != PROTOCOL_VERSION {
                return Err(Error::VersionMismatch {
                    name: "message stream".into(),
                    found: u32::from(version),
                    expected: PROTOCOL_VERSION,
                });
            }
            if len > MAX_PAYLOAD {
                return Err(Error::Protocol(format!("payload of {len} bytes")));
            }
            if self.inbuf.len() - pos - HEADER_LEN < len {
                break;
            }
            let start = pos + HEADER_LEN;
            out.push(Msg {
                kind,
                payload: self.inbuf[start..start + len].to_vec(),
            });
            pos = start + len;
            added += 1;
        }
        self.inbuf.drain(..pos);
        self.stats.received += added as u64;
        if eof && added == 0 {
            return Err(Error::Closed);
        }
        Ok(added)
    }

    /// Like [`Conn::recv`], but keeps only the newest message of each kind
    /// (for the newest-wins channels of §13.3), in order of arrival.
    pub fn recv_newest(&mut self) -> Result<Vec<Msg>, Error> {
        let mut all = Vec::new();
        self.recv(&mut all)?;
        let mut keep: Vec<Msg> = Vec::new();
        for m in all.into_iter().rev() {
            if !keep.iter().any(|k| k.kind == m.kind) {
                keep.push(m);
            }
        }
        keep.reverse();
        Ok(keep)
    }
}

/// A listening socket, non-blocking, readable and writable by its owner only
/// (SPEC §13.4).
#[derive(Debug)]
pub struct Listener {
    inner: UnixListener,
    path: PathBuf,
}

impl Listener {
    /// Binds `path`. A socket file left by a process that died is removed; a
    /// live listener on `path` is an error.
    pub fn bind(path: &Path) -> Result<Listener, Error> {
        let os = |op, e: io::Error| Error::Os {
            op,
            name: path.display().to_string(),
            source: e,
        };
        if path.exists() {
            if UnixStream::connect(path).is_ok() {
                return Err(os(
                    "bind",
                    io::Error::new(io::ErrorKind::AddrInUse, "a live listener owns this path"),
                ));
            }
            std::fs::remove_file(path).map_err(|e| os("remove stale socket", e))?;
        }
        let inner = UnixListener::bind(path).map_err(|e| os("bind", e))?;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| os("chmod", e))?;
        inner
            .set_nonblocking(true)
            .map_err(|e| os("set_nonblocking", e))?;
        Ok(Listener {
            inner,
            path: path.to_owned(),
        })
    }

    /// Accepts one pending connection, if any, without waiting.
    pub fn accept(&self) -> Result<Option<Conn>, Error> {
        match self.inner.accept() {
            Ok((s, _)) => Conn::from_stream(s).map(Some),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(io_err("accept", e)),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drain(rx: &mut Conn) -> Vec<Msg> {
        let mut v = Vec::new();
        let _ = rx.recv(&mut v);
        v
    }

    #[test]
    fn messages_arrive_framed_and_in_order() {
        let (mut a, mut b) = Conn::pair().unwrap();
        assert_eq!(
            a.send(MsgKind::SCENE_SNAPSHOT, b"one").unwrap(),
            Sent::Written
        );
        a.send(MsgKind::GATE_THRESHOLDS, b"").unwrap();
        a.send(MsgKind::SCENE_SNAPSHOT, &[9; 70_000]).unwrap();
        let mut got = Vec::new();
        for _ in 0..1000 {
            a.flush().unwrap();
            b.recv(&mut got).unwrap();
            if got.len() == 3 {
                break;
            }
        }
        assert_eq!(got.len(), 3);
        assert_eq!(
            (got[0].kind, got[0].payload.as_slice()),
            (MsgKind::SCENE_SNAPSHOT, &b"one"[..])
        );
        assert_eq!(
            (got[1].kind, got[1].payload.len()),
            (MsgKind::GATE_THRESHOLDS, 0)
        );
        assert_eq!(got[2].payload, vec![9; 70_000]);
        assert_eq!(b.stats().received, 3);
    }

    #[test]
    fn a_stalled_peer_never_blocks_the_sender_and_newest_wins() {
        let (mut tx, mut rx) = Conn::pair().unwrap();
        let payload = |i: u32| {
            let mut p = i.to_le_bytes().to_vec();
            p.resize(4096, 0);
            p
        };
        // The peer reads nothing: the socket fills, then messages queue and
        // replace each other. Every send returns at once.
        let n = 5_000u32;
        for i in 0..n {
            tx.send(MsgKind::POSE_ESTIMATE, &payload(i)).unwrap();
            tx.send(MsgKind::GATE_STATUS, &payload(i)).unwrap();
        }
        let s = tx.stats();
        assert!(s.superseded > 0, "{s:?}");
        assert!(tx.queued() <= 3, "queue bounded: {}", tx.queued());
        // The peer wakes up: the last message of each kind is the newest.
        let mut got = Vec::new();
        for _ in 0..100_000 {
            tx.flush().unwrap();
            rx.recv(&mut got).unwrap();
            if tx.queued() == 0 && got.last().is_some_and(|m| m.payload == payload(n - 1)) {
                break;
            }
        }
        for kind in [MsgKind::POSE_ESTIMATE, MsgKind::GATE_STATUS] {
            let last = got.iter().rev().find(|m| m.kind == kind).unwrap();
            assert_eq!(last.payload, payload(n - 1));
        }
        // Every message was either sent or replaced by a newer one.
        let s = tx.stats();
        assert_eq!(s.sent + s.superseded, u64::from(2 * n));
        assert_eq!(rx.stats().received, s.sent);
    }

    #[test]
    fn recv_newest_keeps_one_per_kind() {
        let (mut a, mut b) = Conn::pair().unwrap();
        for i in 0..5u8 {
            a.send(MsgKind::SCENE_SNAPSHOT, &[i]).unwrap();
            a.send(MsgKind::KEYER_PRESET, &[10 + i]).unwrap();
        }
        let v = b.recv_newest().unwrap();
        assert_eq!(
            v,
            vec![
                Msg {
                    kind: MsgKind::SCENE_SNAPSHOT,
                    payload: vec![4]
                },
                Msg {
                    kind: MsgKind::KEYER_PRESET,
                    payload: vec![14]
                },
            ]
        );
    }

    #[test]
    fn another_version_or_garbage_is_refused_and_close_is_seen() {
        let (a, mut b) = Conn::pair().unwrap();
        let mut f = frame(MsgKind::VCORE_REQUEST, b"status").unwrap();
        f[4..6].copy_from_slice(&((PROTOCOL_VERSION + 1) as u16).to_le_bytes());
        (&a.stream).write_all(&f).unwrap();
        let e = b.recv(&mut Vec::new()).unwrap_err();
        assert!(
            matches!(e, Error::VersionMismatch { found, .. } if found == PROTOCOL_VERSION + 1),
            "{e}"
        );

        let (a, mut b) = Conn::pair().unwrap();
        (&a.stream).write_all(b"GET / HTTP/1.1\r\n").unwrap();
        assert!(matches!(b.recv(&mut Vec::new()), Err(Error::Protocol(_))));

        let (mut a, mut b) = Conn::pair().unwrap();
        a.send(MsgKind::VCORE_REPLY, b"ok").unwrap();
        drop(a);
        assert_eq!(drain(&mut b).len(), 1);
        assert!(matches!(b.recv(&mut Vec::new()), Err(Error::Closed)));
        assert!(frame(MsgKind(99), &vec![0; MAX_PAYLOAD + 1]).is_err());
    }

    #[test]
    fn listener_accepts_without_waiting_and_replaces_a_stale_socket() {
        let dir = std::env::temp_dir().join(format!("ntlm{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("v.sock");
        {
            let l = Listener::bind(&path).unwrap();
            assert!(l.accept().unwrap().is_none());
            assert!(Listener::bind(&path).is_err(), "live listener kept");
            // That bind probed with a connection; take it off the queue.
            while l.accept().unwrap().is_none() {}
            let mut c = Conn::connect(&path).unwrap();
            let mut s = loop {
                if let Some(s) = l.accept().unwrap() {
                    break s;
                }
            };
            c.send(MsgKind::VCORE_REQUEST, b"status").unwrap();
            let mut got = Vec::new();
            while got.is_empty() {
                s.recv(&mut got).unwrap();
            }
            assert_eq!(got[0].payload, b"status");
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        assert!(!path.exists(), "listener removes its socket on drop");
        // A socket file left by a process that died (std does not unlink).
        drop(UnixListener::bind(&path).unwrap());
        assert!(path.exists());
        let l = Listener::bind(&path).unwrap();
        drop(l);
        assert!(!path.exists());
        assert!(matches!(Conn::connect(&path), Err(Error::NotFound { .. })));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
