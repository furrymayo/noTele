//! Client of the video core's local control socket (SPEC §13.4). One
//! connection, reconnected on demand; requests are answered in order, so a
//! request waits for the reply with its id (or times out). The 100 ms
//! `VIDEO_COUNTERS` pushes the core sends to an active client are drained
//! and surfaced through [`VcoreClient::poll`].
//!
//! Nothing here is on the program path: a slow or absent video core only
//! means the API answers 503 and the alarm `vcore_unreachable`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use notele_ipc::msg::Msg;
use notele_ipc::vcore::{
    CountersMsg, Reply, command, decode_counters, decode_reply, encode_request, result,
};
use notele_ipc::{Conn, MsgKind};

/// How long a request waits for its reply.
pub const REQUEST_TIMEOUT: Duration = Duration::from_millis(500);
/// Shortest blocking wait for a reply (the remaining time is used when more).
const MIN_WAIT: Duration = Duration::from_millis(1);

#[derive(Debug)]
pub enum VcoreError {
    /// Could not connect (no socket, refused, permission).
    Connect(String),
    /// The connection failed mid-request.
    Io(String),
    /// No reply within [`REQUEST_TIMEOUT`].
    Timeout,
    /// The core said the command is not available on this channel.
    NotAvailable,
    /// The core refused the request as malformed.
    BadRequest,
    /// The core's input refused the command (NDI runtime missing, discovery
    /// failed); its reason.
    Failed(String),
    /// A reply the client could not decode.
    Protocol(String),
}

impl std::fmt::Display for VcoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VcoreError::Connect(e) => write!(f, "cannot connect: {e}"),
            VcoreError::Io(e) => write!(f, "connection failed: {e}"),
            VcoreError::Timeout => write!(f, "no reply within {} ms", REQUEST_TIMEOUT.as_millis()),
            VcoreError::NotAvailable => write!(f, "not available on this channel"),
            VcoreError::BadRequest => write!(f, "the video core refused the request"),
            VcoreError::Failed(e) => write!(f, "the video core's input refused: {e}"),
            VcoreError::Protocol(e) => write!(f, "bad reply: {e}"),
        }
    }
}

impl VcoreError {
    /// Whether the connection is gone (and the next call reconnects).
    pub fn is_connection(&self) -> bool {
        matches!(
            self,
            VcoreError::Connect(_) | VcoreError::Io(_) | VcoreError::Timeout
        )
    }
}

pub struct VcoreClient {
    path: PathBuf,
    conn: Option<Conn>,
    next_id: u32,
    /// Counters pushes received while waiting for replies.
    pushes: Vec<CountersMsg>,
    scratch: Vec<Msg>,
}

impl VcoreClient {
    pub fn new(path: &Path) -> VcoreClient {
        VcoreClient {
            path: path.to_path_buf(),
            conn: None,
            next_id: 1,
            pushes: Vec::new(),
            scratch: Vec::new(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_connected(&self) -> bool {
        self.conn.is_some()
    }

    fn connect(&mut self) -> Result<&mut Conn, VcoreError> {
        if self.conn.is_none() {
            let c = Conn::connect(&self.path).map_err(|e| VcoreError::Connect(e.to_string()))?;
            self.conn = Some(c);
        }
        self.conn
            .as_mut()
            .ok_or_else(|| VcoreError::Connect("no connection".into()))
    }

    fn take_message(&mut self, m: Msg) -> Option<Reply> {
        match m.kind {
            MsgKind::VCORE_REPLY => decode_reply(&m.payload).ok(),
            MsgKind::VIDEO_COUNTERS => {
                if let Ok(c) = decode_counters(&m.payload) {
                    self.pushes.push(c);
                }
                None
            }
            _ => None,
        }
    }

    /// Sends one command and waits for its reply.
    pub fn request(&mut self, cmd: u8, arg: Option<&str>) -> Result<Reply, VcoreError> {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let payload = encode_request(id, cmd, arg);
        let outcome = self.request_inner(id, &payload);
        if let Err(e) = &outcome
            && e.is_connection()
        {
            self.conn = None;
        }
        outcome
    }

    fn request_inner(&mut self, id: u32, payload: &[u8]) -> Result<Reply, VcoreError> {
        {
            let conn = self.connect()?;
            conn.send(MsgKind::VCORE_REQUEST, payload)
                .map_err(|e| VcoreError::Io(e.to_string()))?;
            conn.flush().map_err(|e| VcoreError::Io(e.to_string()))?;
        }
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        loop {
            let mut msgs = std::mem::take(&mut self.scratch);
            msgs.clear();
            let remaining = deadline.saturating_duration_since(Instant::now());
            let n = {
                let conn = self.connect()?;
                conn.flush().map_err(|e| VcoreError::Io(e.to_string()))?;
                // Block for the reply (the control process is not real-time;
                // a sleep-and-poll loop would add a scheduler quantum).
                conn.recv_wait(&mut msgs, remaining.max(MIN_WAIT))
                    .map_err(|e| VcoreError::Io(e.to_string()))
            };
            let n = match n {
                Ok(n) => n,
                Err(e) => {
                    self.scratch = msgs;
                    return Err(e);
                }
            };
            let mut found = None;
            for m in msgs.drain(..) {
                if let Some(r) = self.take_message(m)
                    && r.request_id == id
                {
                    found = Some(r);
                }
                // Replies to other ids (none expected: one request at a
                // time) are dropped.
            }
            self.scratch = msgs;
            if let Some(r) = found {
                return match r.result {
                    result::OK => Ok(r),
                    result::NOT_AVAILABLE => Err(VcoreError::NotAvailable),
                    result::BAD_REQUEST => Err(VcoreError::BadRequest),
                    result::FAILED => Err(VcoreError::Failed(r.text.unwrap_or_default())),
                    other => Err(VcoreError::Protocol(format!("result code {other}"))),
                };
            }
            if n == 0 && Instant::now() >= deadline {
                return Err(VcoreError::Timeout);
            }
        }
    }

    pub fn status(&mut self) -> Result<Reply, VcoreError> {
        self.request(command::STATUS, None)
    }

    /// The core's RT monitor report (D-075). A core older than
    /// `RT_STATUS` answers `BadRequest`.
    pub fn rt_status(&mut self) -> Result<Reply, VcoreError> {
        self.request(command::RT_STATUS, None)
    }

    pub fn mix_enable(&mut self) -> Result<Reply, VcoreError> {
        self.request(command::MIX_ENABLE, None)
    }

    pub fn mix_disable(&mut self) -> Result<Reply, VcoreError> {
        self.request(command::MIX_DISABLE, None)
    }

    pub fn list_sources(&mut self) -> Result<Reply, VcoreError> {
        self.request(command::LIST_SOURCES, None)
    }

    pub fn select_source(&mut self, name: &str) -> Result<Reply, VcoreError> {
        self.request(command::SELECT_SOURCE, Some(name))
    }

    /// Drains what the core pushed without a request pending; returns the
    /// newest counters push, if any.
    pub fn poll(&mut self) -> Result<Option<CountersMsg>, VcoreError> {
        if self.conn.is_none() {
            return Ok(None);
        }
        let mut msgs = std::mem::take(&mut self.scratch);
        msgs.clear();
        let outcome = {
            let conn = self.connect()?;
            conn.recv(&mut msgs)
                .map_err(|e| VcoreError::Io(e.to_string()))
        };
        if let Err(e) = outcome {
            self.conn = None;
            self.scratch = msgs;
            return Err(e);
        }
        for m in msgs.drain(..) {
            self.take_message(m);
        }
        self.scratch = msgs;
        Ok(self.pushes.drain(..).next_back())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notele_ipc::Listener;
    use notele_ipc::status::STATUS_COUNTERS;
    use notele_ipc::vcore::{VcoreStatus, decode_request, encode_counters, encode_reply};

    fn sock_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("notele-api-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("v.sock")
    }

    /// A stand-in for the core's control thread: answers STATUS and the mix
    /// commands, says NOT_AVAILABLE to sources, pushes counters once.
    fn fake_core(listener: Listener, replies: usize) -> std::thread::JoinHandle<Vec<u8>> {
        std::thread::spawn(move || {
            let mut seen = Vec::new();
            let mut conn = loop {
                if let Some(c) = listener.accept().unwrap() {
                    break c;
                }
                std::thread::sleep(Duration::from_millis(1));
            };
            let mut mix = true;
            let mut msgs = Vec::new();
            let start = Instant::now();
            while seen.len() < replies && start.elapsed() < Duration::from_secs(5) {
                msgs.clear();
                conn.recv(&mut msgs).unwrap();
                for m in &msgs {
                    let req = decode_request(&m.payload).unwrap();
                    seen.push(req.command);
                    let (res, status) = match req.command {
                        command::MIX_ENABLE => {
                            mix = true;
                            (result::OK, true)
                        }
                        command::MIX_DISABLE => {
                            mix = false;
                            (result::OK, true)
                        }
                        command::STATUS => (result::OK, true),
                        command::LIST_SOURCES => (result::NOT_AVAILABLE, false),
                        command::SELECT_SOURCE => (result::FAILED, false),
                        _ => (result::BAD_REQUEST, false),
                    };
                    // A counters push ahead of the reply, as the core does.
                    conn.send(
                        MsgKind::VIDEO_COUNTERS,
                        &encode_counters(&CountersMsg {
                            run: 3,
                            counters: [7; STATUS_COUNTERS],
                        }),
                    )
                    .unwrap();
                    let mut reply = Reply::new(req.request_id, res);
                    reply.status = status.then_some(VcoreStatus {
                        run: 3,
                        state: 2,
                        latency_frames: 4,
                        mix_enabled: mix,
                        input_signal: 0,
                        last_frame_plus_1: 9,
                        counters: [7; STATUS_COUNTERS],
                    });
                    if res == result::FAILED {
                        reply.text = Some("NDI unavailable".to_owned());
                    }
                    conn.send(MsgKind::VCORE_REPLY, &encode_reply(&reply))
                        .unwrap();
                    conn.flush().unwrap();
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            seen
        })
    }

    #[test]
    fn requests_round_trip_and_errors_are_typed() {
        let path = sock_path("vcore");
        let listener = Listener::bind(&path).unwrap();
        let core = fake_core(listener, 6);
        let mut c = VcoreClient::new(&path);
        let r = c.status().unwrap();
        assert_eq!(r.status.as_ref().unwrap().latency_frames, 4);
        assert!(c.is_connected());
        let r = c.mix_disable().unwrap();
        assert!(!r.status.unwrap().mix_enabled);
        let r = c.mix_enable().unwrap();
        assert!(r.status.unwrap().mix_enabled);
        assert!(matches!(c.list_sources(), Err(VcoreError::NotAvailable)));
        // A refusal with a reason keeps the reason and the connection.
        match c.select_source("cam 2") {
            Err(VcoreError::Failed(t)) => assert_eq!(t, "NDI unavailable"),
            other => panic!("{other:?}"),
        }
        assert!(c.is_connected());
        // The pushes the core sent were kept.
        assert_eq!(c.poll().unwrap().map(|p| p.run), Some(3));
        assert!(c.poll().unwrap().is_none());
        c.status().unwrap();
        assert_eq!(core.join().unwrap(), vec![1, 3, 2, 4, 5, 1]);
    }

    #[test]
    fn missing_core_is_a_connect_error_and_reconnects() {
        let path = sock_path("vcore-missing");
        let mut c = VcoreClient::new(&path);
        let e = c.status().unwrap_err();
        assert!(matches!(e, VcoreError::Connect(_)), "{e}");
        assert!(!c.is_connected());
        // Now a core appears: the next request connects.
        let listener = Listener::bind(&path).unwrap();
        let core = fake_core(listener, 1);
        assert!(c.status().is_ok());
        core.join().unwrap();
        // Core gone: the request fails with a connection error and the
        // client drops the connection.
        std::thread::sleep(Duration::from_millis(20));
        let e = c.status().unwrap_err();
        assert!(e.is_connection(), "{e}");
        assert!(!c.is_connected());
    }
}
