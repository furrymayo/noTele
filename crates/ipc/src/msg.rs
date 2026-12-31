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
//! [`Conn::send`] writes what the socket takes now and queues the rest. What
//! happens to a queued message depends on its kind's [`Delivery`], assigned
//! once in [`MsgKind::delivery`]:
//!
//! - [`Delivery::NewestWins`] (the §13.3 channels, kinds 1 to 7): a newer
//!   message of a kind the peer has not started to receive **replaces** the
//!   queued one ([`Sent::Superseded`], counted). At most one per kind waits.
//! - [`Delivery::Ordered`] (the §13.4 requests and replies, and every kind
//!   this build does not know): never replaced, delivered in order. At most
//!   [`ORDERED_QUEUE_MAX`] wait; past that `send` returns [`Error::Full`]
//!   and the message is not queued (counted as refused). The caller sees the
//!   refusal; nothing is dropped silently.
//!
//! So a stalled or slow peer costs the sender a bounded queue and never a
//! wait. Call [`Conn::flush`] (or `send`) regularly to move queued bytes.
//! [`Conn::recv`] reads at most [`RECV_BUDGET`] bytes per call, so a peer
//! that never stops writing cannot keep one call looping or grow the input
//! buffer without bound.
//!
//! **Not for real-time threads.** `send`, `flush` and `recv` allocate (the
//! framed copy of each message, the queue, the input buffer and each
//! received payload) and make system calls. The video core calls them from
//! its control thread, never from its real-time threads (SPEC §3.4).
//!
//! Why stream sockets and not `SOCK_SEQPACKET` (the SPEC's first choice):
//! macOS has no `SOCK_SEQPACKET` for Unix sockets, and the standard library's
//! `UnixStream` needs no `unsafe` code; the framing above restores message
//! boundaries and is checked on every message (D-033).

use crate::{Error, PROTOCOL_VERSION};
use std::io::{self, Read, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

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
    /// reconnect). Payload: [`crate::scene`] (`SceneSnapshot`, M5-10).
    pub const SCENE_SNAPSHOT: MsgKind = MsgKind(2);
    /// control -> render: `GateThresholds`. Payload: [`crate::scene`]
    /// (`GateThresholds`, M5-10).
    pub const GATE_THRESHOLDS: MsgKind = MsgKind(3);
    /// control -> render: `KeyerPreset`. Payload: M4-04 / M5-10.
    pub const KEYER_PRESET: MsgKind = MsgKind(4);
    /// render -> control: gate states and `GraphicConfidence`, on change and
    /// at 10 Hz. Payload: [`crate::scene::GateReport`] (M5-10 defines it as
    /// the receiver; M4-04 sends it).
    pub const GATE_STATUS: MsgKind = MsgKind(5);
    /// video core -> control: counters, signal and reference status, 10 Hz.
    /// Payload: M4-02.
    pub const VIDEO_COUNTERS: MsgKind = MsgKind(6);
    /// render -> control: frame counters for the degraded-rate alarm, at
    /// 10 Hz with the gate report. Payload: [`crate::scene::RenderHealth`]
    /// (card t_18ac951a). Additive: a control that does not know the kind
    /// ignores it, and a render that does not send it leaves the rate
    /// unknown.
    pub const RENDER_HEALTH: MsgKind = MsgKind(7);
    /// render -> control: the render's RT monitor report, on change and
    /// every 1 s (newest wins). Payload: [`crate::rtmon::RtReport`] (D-075,
    /// card t_91918edb). Additive: a control that does not know the kind
    /// ignores it; a render that does not send it leaves its RT state
    /// unknown.
    pub const RENDER_RT: MsgKind = MsgKind(8);
    /// client -> video core, on its local control socket (§13.4): status,
    /// mix enable, mix disable, list sources, select source. Payload: M4-02,
    /// M4-07.
    pub const VCORE_REQUEST: MsgKind = MsgKind(16);
    /// video core -> client: the reply to one request. Payload: M4-02.
    pub const VCORE_REPLY: MsgKind = MsgKind(17);
}

/// What happens to a message of one kind that the socket cannot take yet
/// (module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// Only the newest queued message of the kind is kept (§13.3).
    NewestWins,
    /// Every message is delivered, in order, or refused at the bound (§13.4).
    Ordered,
}

impl MsgKind {
    /// The delivery policy of this kind. Kinds not listed here (a newer
    /// peer's, or a mistake) are [`Delivery::Ordered`]: losing a message
    /// silently is never the default.
    pub fn delivery(self) -> Delivery {
        match self {
            MsgKind::POSE_ESTIMATE
            | MsgKind::SCENE_SNAPSHOT
            | MsgKind::GATE_THRESHOLDS
            | MsgKind::KEYER_PRESET
            | MsgKind::GATE_STATUS
            | MsgKind::VIDEO_COUNTERS
            | MsgKind::RENDER_HEALTH
            | MsgKind::RENDER_RT => Delivery::NewestWins,
            _ => Delivery::Ordered,
        }
    }
}

/// Most [`Delivery::Ordered`] messages a connection queues; one more is
/// refused with [`Error::Full`].
pub const ORDERED_QUEUE_MAX: usize = 32;
/// Most bytes [`Conn::recv`] reads from the socket in one call.
pub const RECV_BUDGET: usize = 1 << 20;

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
    /// Queued, replacing an unsent message of the same kind (newest-wins
    /// kinds only).
    Superseded,
}

/// Counters of one connection (SPEC §17.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConnStats {
    pub sent: u64,
    pub superseded: u64,
    /// Ordered messages refused because [`ORDERED_QUEUE_MAX`] were queued.
    pub refused: u64,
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
    /// Whole messages not started yet, oldest first: at most one per
    /// newest-wins kind and [`ORDERED_QUEUE_MAX`] ordered ones.
    pending: Vec<(MsgKind, Vec<u8>)>,
    inbuf: Vec<u8>,
    /// Bytes `recv` may read per call ([`RECV_BUDGET`]; tests lower it).
    recv_budget: usize,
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
            recv_budget: RECV_BUDGET,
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

    /// Sends one message without waiting, by the kind's [`Delivery`]
    /// (module docs). `Err(Full)` when an ordered message finds
    /// [`ORDERED_QUEUE_MAX`] queued: it was not sent and will not be.
    ///
    /// Allocates (the framed copy): not for real-time threads.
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
        match kind.delivery() {
            Delivery::NewestWins => {
                if let Some(slot) = self.pending.iter_mut().find(|(k, _)| *k == kind) {
                    slot.1 = f;
                    self.stats.superseded += 1;
                    return Ok(Sent::Superseded);
                }
            }
            Delivery::Ordered => {
                let queued = self
                    .pending
                    .iter()
                    .filter(|(k, _)| k.delivery() == Delivery::Ordered)
                    .count();
                if queued >= ORDERED_QUEUE_MAX {
                    self.stats.refused += 1;
                    return Err(Error::Full {
                        kind: kind.0,
                        queued,
                    });
                }
            }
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

    /// Reads what is available now, at most [`RECV_BUDGET`] bytes, and
    /// appends complete messages to `out`, in order. Returns how many were
    /// added; bytes past the budget wait for the next call. `Err(Closed)`
    /// once the peer has closed and nothing is left; `Err(VersionMismatch)`
    /// or `Err(Protocol)` for a stream this build must not read (drop the
    /// connection).
    ///
    /// The input buffer holds at most one incomplete message plus one
    /// budget. Allocates (the buffer and each payload): not for real-time
    /// threads.
    pub fn recv(&mut self, out: &mut Vec<Msg>) -> Result<usize, Error> {
        let mut eof = false;
        let mut chunk = [0u8; 64 * 1024];
        let mut budget = self.recv_budget;
        while budget > 0 {
            let want = budget.min(chunk.len());
            match self.stream.read(&mut chunk[..want]) {
                Ok(0) => {
                    eof = true;
                    break;
                }
                Ok(n) => {
                    self.inbuf.extend_from_slice(&chunk[..n]);
                    budget -= n;
                }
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

    /// Waits up to `timeout` for bytes to arrive, then behaves as
    /// [`Conn::recv`]. For a client that may block (the control process's
    /// video-core client, card M5-10), where a sleep-and-poll loop would add
    /// a scheduler quantum per reply. Never for a real-time thread. The
    /// stream stays non-blocking: `poll(2)` does the waiting. Returns `Ok(0)`
    /// on timeout; `Err(Closed)` when the peer closed with nothing to add.
    pub fn recv_wait(&mut self, out: &mut Vec<Msg>, timeout: Duration) -> Result<usize, Error> {
        if !self.inbuf.is_empty() {
            let n = self.recv(out)?;
            if n > 0 {
                return Ok(n);
            }
        }
        use std::os::fd::AsRawFd;
        let readable = crate::sys::wait_readable(self.stream.as_raw_fd(), timeout)
            .map_err(|e| io_err("poll", e))?;
        if !readable {
            return Ok(0);
        }
        self.recv(out)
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
    /// live listener on `path` is an error, and so is anything at `path`
    /// that is not a socket (it is never removed: a mistyped path must not
    /// delete a file).
    pub fn bind(path: &Path) -> Result<Listener, Error> {
        let os = |op, e: io::Error| Error::Os {
            op,
            name: path.display().to_string(),
            source: e,
        };
        // `symlink_metadata`: a symlink is judged as itself, not its target.
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            if !meta.file_type().is_socket() {
                return Err(os(
                    "bind",
                    io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        "path exists and is not a socket; not removing it",
                    ),
                ));
            }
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
    fn recv_wait_blocks_until_a_message_or_the_timeout() {
        let (mut a, mut b) = Conn::pair().unwrap();
        let mut got = Vec::new();
        // Nothing sent: times out with Ok(0) and leaves the stream non-blocking.
        let t = std::time::Instant::now();
        assert_eq!(b.recv_wait(&mut got, Duration::from_millis(30)).unwrap(), 0);
        assert!(
            t.elapsed() >= Duration::from_millis(25),
            "{:?}",
            t.elapsed()
        );
        assert_eq!(b.recv(&mut got).unwrap(), 0); // would hang if still blocking
        // A message sent from another thread after a delay arrives inside the wait.
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            a.send(MsgKind::VCORE_REPLY, b"r").unwrap();
            a.flush().unwrap();
            a
        });
        let t = std::time::Instant::now();
        assert_eq!(
            b.recv_wait(&mut got, Duration::from_millis(500)).unwrap(),
            1
        );
        assert!(
            t.elapsed() < Duration::from_millis(400),
            "{:?}",
            t.elapsed()
        );
        assert_eq!(got[0].payload, b"r");
        // Peer gone: Closed.
        drop(sender.join().unwrap());
        assert!(matches!(
            b.recv_wait(&mut got, Duration::from_millis(50)),
            Err(Error::Closed)
        ));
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

    /// Sends newest-wins filler until the socket stops taking bytes, so the
    /// next message queues. Portable: assumes no socket buffer size.
    fn fill_socket(tx: &mut Conn) {
        for i in 0..100_000u32 {
            let mut p = i.to_le_bytes().to_vec();
            p.resize(4096, 0);
            tx.send(MsgKind::SCENE_SNAPSHOT, &p).unwrap();
            if tx.queued() > 0 {
                return;
            }
        }
        panic!("socket never filled");
    }

    /// Lets the peer read until the sender's queue is empty.
    fn drain_all(tx: &mut Conn, rx: &mut Conn) -> Vec<Msg> {
        let mut got = Vec::new();
        for _ in 0..100_000 {
            tx.flush().unwrap();
            rx.recv(&mut got).unwrap();
            if tx.queued() == 0 {
                break;
            }
        }
        assert_eq!(tx.queued(), 0, "queue drained");
        rx.recv(&mut got).unwrap();
        got
    }

    #[test]
    fn control_requests_queued_behind_a_full_socket_are_all_delivered_in_order() {
        // Review probe on 7e64fd2: "mix disable" was superseded by "status"
        // and the video core received only "status".
        let (mut tx, mut rx) = Conn::pair().unwrap();
        fill_socket(&mut tx);
        assert_eq!(
            tx.send(MsgKind::VCORE_REQUEST, b"mix disable").unwrap(),
            Sent::Queued
        );
        assert_eq!(
            tx.send(MsgKind::VCORE_REQUEST, b"status").unwrap(),
            Sent::Queued
        );
        let got = drain_all(&mut tx, &mut rx);
        let reqs: Vec<&[u8]> = got
            .iter()
            .filter(|m| m.kind == MsgKind::VCORE_REQUEST)
            .map(|m| m.payload.as_slice())
            .collect();
        assert_eq!(reqs, vec![&b"mix disable"[..], &b"status"[..]]);
    }

    #[test]
    fn ordered_queue_refuses_past_its_bound_and_delivers_the_rest_in_order() {
        let (mut tx, mut rx) = Conn::pair().unwrap();
        fill_socket(&mut tx);
        for i in 0..ORDERED_QUEUE_MAX as u32 {
            assert_eq!(
                tx.send(MsgKind::VCORE_REPLY, &i.to_le_bytes()).unwrap(),
                Sent::Queued
            );
        }
        let e = tx
            .send(MsgKind::VCORE_REPLY, &u32::MAX.to_le_bytes())
            .unwrap_err();
        assert!(
            matches!(e, Error::Full { kind: 17, queued } if queued == ORDERED_QUEUE_MAX),
            "{e}"
        );
        // A kind this build does not know is ordered, so it is refused too.
        assert!(matches!(
            tx.send(MsgKind(999), b"x"),
            Err(Error::Full { kind: 999, .. })
        ));
        // The bound is on ordered messages only: newest-wins kinds still go.
        assert!(matches!(
            tx.send(MsgKind::SCENE_SNAPSHOT, b"newest").unwrap(),
            Sent::Queued | Sent::Superseded
        ));
        assert_eq!(tx.stats().refused, 2);
        let got = drain_all(&mut tx, &mut rx);
        let replies: Vec<u32> = got
            .iter()
            .filter(|m| m.kind == MsgKind::VCORE_REPLY)
            .map(|m| u32::from_le_bytes(m.payload[..4].try_into().unwrap()))
            .collect();
        assert_eq!(replies, (0..ORDERED_QUEUE_MAX as u32).collect::<Vec<_>>());
        assert!(!got.iter().any(|m| m.kind == MsgKind(999)));
        let last_scene = got
            .iter()
            .rev()
            .find(|m| m.kind == MsgKind::SCENE_SNAPSHOT)
            .unwrap();
        assert_eq!(last_scene.payload, b"newest");
        // Once drained, ordered messages are accepted again.
        assert_eq!(
            tx.send(MsgKind::VCORE_REPLY, b"again").unwrap(),
            Sent::Written
        );
    }

    #[test]
    fn delivery_policy_per_kind() {
        // 8: RENDER_RT (D-075).
        for k in 1..=8 {
            assert_eq!(MsgKind(k).delivery(), Delivery::NewestWins, "kind {k}");
        }
        for k in [0, 9, 15, 16, 17, 18, 999, u16::MAX] {
            assert_eq!(MsgKind(k).delivery(), Delivery::Ordered, "kind {k}");
        }
    }

    #[test]
    fn recv_returns_while_the_peer_never_stops_writing() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering};
        let (a, mut b) = UnixStream::pair().unwrap();
        let mut rx = Conn::from_stream(a).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_w = stop.clone();
        // A writer that keeps the socket full of valid messages until told
        // to stop (blocking writes: it refills as fast as recv drains).
        let w = std::thread::spawn(move || {
            let f = frame(MsgKind::POSE_ESTIMATE, &[7; 1000]).unwrap();
            while !stop_w.load(Ordering::Relaxed) {
                if b.write_all(&f).is_err() {
                    break;
                }
            }
        });
        let per_call_max = RECV_BUDGET / (HEADER_LEN + 1000) + 1;
        let mut total = 0;
        for _ in 0..50 {
            let mut got = Vec::new();
            let n = rx.recv(&mut got).unwrap();
            total += n;
            assert!(n <= per_call_max, "{n} messages in one call");
            // Only the tail of one incomplete message stays buffered.
            assert!(rx.inbuf.len() < HEADER_LEN + 1000, "{}", rx.inbuf.len());
        }
        // Deterministic cap: with a budget smaller than what the socket
        // holds, one call reads exactly the budget and leaves the rest.
        rx.recv_budget = 4096;
        for _ in 0..20 {
            // Let the writer refill the socket (it holds well over 4 KiB).
            std::thread::sleep(std::time::Duration::from_millis(10));
            let before = rx.inbuf.len();
            let mut got = Vec::new();
            rx.recv(&mut got).unwrap();
            let consumed: usize = got.iter().map(|m| HEADER_LEN + m.payload.len()).sum();
            let read = consumed + rx.inbuf.len() - before;
            assert_eq!(read, 4096, "bytes read in one call");
            total += got.len();
        }
        stop.store(true, Ordering::Relaxed);
        drop(rx);
        w.join().unwrap();
        assert!(total > 0);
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

    #[test]
    fn listener_never_removes_a_file_that_is_not_a_socket() {
        let dir = std::env::temp_dir().join(format!("ntlf{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, b"keep me").unwrap();
        let e = Listener::bind(&path).unwrap_err();
        assert!(
            matches!(&e, Error::Os { source, .. } if source.kind() == io::ErrorKind::AlreadyExists),
            "{e}"
        );
        assert_eq!(std::fs::read(&path).unwrap(), b"keep me");
        // Nor a directory.
        let sub = dir.join("d");
        std::fs::create_dir(&sub).unwrap();
        assert!(Listener::bind(&sub).is_err());
        assert!(sub.is_dir());
        // Nor a symlink to a regular file, nor the file behind it.
        let link = dir.join("l.sock");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(Listener::bind(&link).is_err());
        assert!(std::fs::symlink_metadata(&link).is_ok());
        assert_eq!(std::fs::read(&path).unwrap(), b"keep me");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
