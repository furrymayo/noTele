//! The video core's local control socket (SPEC §13.4): status, mix enable
//! and disable (emergency clean), and the live input's source commands
//! (card M4-07; SPEC §12.3). One non-RT thread (`notele-ctl`); nothing here
//! touches an RT thread.
//!
//! Request (`MsgKind::VCORE_REQUEST`, [`wire`] payload): `u32 request_id,
//! u8 command`, then for [`command::SELECT_SOURCE`] a string (the sender
//! name or `ndi://host:port`; empty = select nothing). Reply
//! (`MsgKind::VCORE_REPLY`): `u32 request_id, u8 result, u8 body`, then the
//! body: [`body::NONE`] nothing; [`body::STATUS`] a [`VcoreStatus`] (status,
//! the mix commands and a successful select); [`body::SOURCES`] `u32 count`
//! then `count` × (`str name, str url`) (a successful list); [`body::TEXT`]
//! a string (the reason of a [`result::FAILED`]). Every 100 ms each client
//! that has sent a request also gets `MsgKind::VIDEO_COUNTERS` (newest
//! wins): `u64 run, 16 x u64 counters`.
//!
//! `LIST_SOURCES` never waits on the control thread (the same thread serves
//! `MIX_DISABLE`, emergency clean, for every client; D-039 d). The first
//! list starts discovery, which keeps running; while it has run less than
//! [`LIST_WAIT`] the reply is held for that client and sent once it has,
//! and every other request (that client's too) is answered at once, so a
//! client may see a later request's reply before the list's: match on
//! `request_id`. The RT threads are not involved.
//!
//! `Error::Full` on a reply is never ignored: counter 12 is bumped, a line
//! is logged and that client is closed. An ordered reply is never dropped
//! silently and the core never waits for a client.

use std::path::Path;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use notele_ipc::msg::Msg;
use notele_ipc::status::STATUS_COUNTERS;
use notele_ipc::wire::{Reader, WireError, Writer};
use notele_ipc::{Conn, Error, Listener, MsgKind};

use super::core::{CoreError, CoreHandle, counter, log_code};

/// Request commands.
pub mod command {
    pub const STATUS: u8 = 1;
    pub const MIX_ENABLE: u8 = 2;
    pub const MIX_DISABLE: u8 = 3;
    pub const LIST_SOURCES: u8 = 4;
    pub const SELECT_SOURCE: u8 = 5;
}

/// Reply results.
pub mod result {
    pub const OK: u8 = 0;
    /// Not available on this channel (no live input with selectable
    /// sources; card M4-07).
    pub const NOT_AVAILABLE: u8 = 1;
    pub const BAD_REQUEST: u8 = 2;
    /// The input refused the command (NDI runtime missing, discovery
    /// failed); the body is the reason.
    pub const FAILED: u8 = 3;
}

/// Reply bodies.
pub mod body {
    pub const NONE: u8 = 0;
    pub const STATUS: u8 = 1;
    pub const SOURCES: u8 = 2;
    pub const TEXT: u8 = 3;
}

/// How long discovery runs before a `LIST_SOURCES` is answered.
pub const LIST_WAIT: Duration = Duration::from_millis(1500);
/// Most list replies held for one client; a further list is answered at
/// once with what discovery knows.
pub const MAX_HELD_LISTS: usize = 4;

/// Most clients at once; a further one is closed at once.
pub const MAX_CLIENTS: usize = 8;
/// How often the thread polls its clients.
pub const POLL: Duration = Duration::from_millis(5);
/// How often counters are pushed to active clients.
pub const COUNTERS_PERIOD: Duration = Duration::from_millis(100);

/// A decoded request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub request_id: u32,
    pub command: u8,
    /// The source name of a select command.
    pub arg: Option<String>,
}

/// The core's state as a reply carries it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VcoreStatus {
    pub run: u64,
    pub state: u32,
    pub latency_frames: u32,
    pub mix_enabled: bool,
    /// 0 valid, 1 no signal, 2 wrong format.
    pub input_signal: u8,
    pub last_frame_plus_1: u64,
    pub counters: [u64; STATUS_COUNTERS],
}

/// A decoded reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reply {
    pub request_id: u32,
    pub result: u8,
    pub status: Option<VcoreStatus>,
    /// The senders discovery found, `(name, url)` (a `LIST_SOURCES` reply).
    pub sources: Option<Vec<(String, String)>>,
    /// The reason of a `FAILED` result.
    pub text: Option<String>,
}

impl Reply {
    fn new(request_id: u32, result: u8) -> Reply {
        Reply {
            request_id,
            result,
            status: None,
            sources: None,
            text: None,
        }
    }
}

/// The 10 Hz counters push.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CountersMsg {
    pub run: u64,
    pub counters: [u64; STATUS_COUNTERS],
}

pub fn encode_request(request_id: u32, command: u8, arg: Option<&str>) -> Vec<u8> {
    let mut w = Writer::new();
    w.u32(request_id).u8(command);
    if let Some(a) = arg {
        w.str(a);
    }
    w.into_bytes()
}

pub fn decode_request(payload: &[u8]) -> Result<Request, WireError> {
    let mut r = Reader::new(payload);
    let request_id = r.u32()?;
    let command = r.u8()?;
    let arg = if command == command::SELECT_SOURCE {
        Some(r.string()?)
    } else {
        None
    };
    r.finish()?;
    Ok(Request {
        request_id,
        command,
        arg,
    })
}

fn put_status(w: &mut Writer, s: &VcoreStatus) {
    w.u64(s.run)
        .u32(s.state)
        .u32(s.latency_frames)
        .bool(s.mix_enabled)
        .u8(s.input_signal)
        .u64(s.last_frame_plus_1);
    for c in &s.counters {
        w.u64(*c);
    }
}

fn get_counters(r: &mut Reader<'_>) -> Result<[u64; STATUS_COUNTERS], WireError> {
    let mut counters = [0u64; STATUS_COUNTERS];
    for c in counters.iter_mut() {
        *c = r.u64()?;
    }
    Ok(counters)
}

pub fn encode_reply(reply: &Reply) -> Vec<u8> {
    let mut w = Writer::new();
    w.u32(reply.request_id).u8(reply.result);
    if let Some(s) = &reply.status {
        w.u8(body::STATUS);
        put_status(&mut w, s);
    } else if let Some(list) = &reply.sources {
        w.u8(body::SOURCES).u32(list.len() as u32);
        for (name, url) in list {
            w.str(name).str(url);
        }
    } else if let Some(t) = &reply.text {
        w.u8(body::TEXT).str(t);
    } else {
        w.u8(body::NONE);
    }
    w.into_bytes()
}

pub fn decode_reply(payload: &[u8]) -> Result<Reply, WireError> {
    let mut r = Reader::new(payload);
    let request_id = r.u32()?;
    let result = r.u8()?;
    let mut reply = Reply::new(request_id, result);
    match r.u8()? {
        body::NONE => {}
        body::STATUS => {
            let run = r.u64()?;
            let state = r.u32()?;
            let latency_frames = r.u32()?;
            let mix_enabled = r.bool()?;
            let input_signal = r.u8()?;
            let last_frame_plus_1 = r.u64()?;
            let counters = get_counters(&mut r)?;
            reply.status = Some(VcoreStatus {
                run,
                state,
                latency_frames,
                mix_enabled,
                input_signal,
                last_frame_plus_1,
                counters,
            });
        }
        body::SOURCES => {
            let n = r.u32()?;
            let mut list = Vec::with_capacity((n as usize).min(1024));
            for _ in 0..n {
                let name = r.string()?;
                let url = r.string()?;
                list.push((name, url));
            }
            reply.sources = Some(list);
        }
        body::TEXT => reply.text = Some(r.string()?),
        tag => {
            return Err(WireError::BadTag {
                what: "reply body",
                tag,
            });
        }
    }
    r.finish()?;
    Ok(reply)
}

pub fn encode_counters(m: &CountersMsg) -> Vec<u8> {
    let mut w = Writer::new();
    w.u64(m.run);
    for c in &m.counters {
        w.u64(*c);
    }
    w.into_bytes()
}

pub fn decode_counters(payload: &[u8]) -> Result<CountersMsg, WireError> {
    let mut r = Reader::new(payload);
    let run = r.u64()?;
    let counters = get_counters(&mut r)?;
    r.finish()?;
    Ok(CountersMsg { run, counters })
}

fn status_of(h: &CoreHandle) -> VcoreStatus {
    VcoreStatus {
        run: h.run().0,
        state: h.state() as u32,
        latency_frames: h.latency_frames(),
        mix_enabled: h.mix_enabled(),
        input_signal: h.input_signal().min(2) as u8,
        last_frame_plus_1: h.last_frame_plus_1(),
        counters: h.counters(),
    }
}

/// What a request gets: a reply now, or (a list while discovery is
/// younger than [`LIST_WAIT`]) a reply once discovery has had that long.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Now(Reply),
    /// Ask again with [`list_reply`] at this instant.
    Later {
        request_id: u32,
        at: Instant,
    },
}

/// The reply to a list request with what discovery knows now; never waits.
pub fn list_reply(h: &CoreHandle, request_id: u32) -> Reply {
    let mut reply = Reply::new(request_id, result::OK);
    match h.source().map(|s| s.discover()) {
        None => reply.result = result::NOT_AVAILABLE,
        Some(Ok((list, _))) => reply.sources = Some(list),
        Some(Err(e)) => {
            reply.result = result::FAILED;
            reply.text = Some(e.to_string());
        }
    }
    reply
}

/// Answers one request; the reply is encoded by the caller. Never waits.
pub fn handle_request(h: &CoreHandle, req: &Request) -> Answer {
    let mut reply = Reply::new(req.request_id, result::OK);
    match req.command {
        command::STATUS => reply.status = Some(status_of(h)),
        command::MIX_ENABLE => {
            h.set_mix_enabled(true);
            reply.status = Some(status_of(h));
        }
        command::MIX_DISABLE => {
            h.set_mix_enabled(false);
            reply.status = Some(status_of(h));
        }
        command::LIST_SOURCES => match h.source().map(|s| s.discover()) {
            None => reply.result = result::NOT_AVAILABLE,
            Some(Ok((list, had))) => {
                if had < LIST_WAIT {
                    return Answer::Later {
                        request_id: req.request_id,
                        at: Instant::now() + (LIST_WAIT - had),
                    };
                }
                reply.sources = Some(list);
            }
            Some(Err(e)) => {
                reply.result = result::FAILED;
                reply.text = Some(e.to_string());
            }
        },
        command::SELECT_SOURCE => match h.source() {
            None => reply.result = result::NOT_AVAILABLE,
            Some(src) => {
                let arg = req.arg.as_deref().unwrap_or("");
                let arg = (!arg.trim().is_empty()).then_some(arg.trim());
                match src.select(arg) {
                    Ok(()) => reply.status = Some(status_of(h)),
                    Err(e) => {
                        reply.result = result::FAILED;
                        reply.text = Some(e.to_string());
                    }
                }
            }
        },
        _ => reply.result = result::BAD_REQUEST,
    }
    Answer::Now(reply)
}

struct Client {
    conn: Conn,
    /// Has sent at least one request: gets the counters push.
    active: bool,
    id: u64,
    /// List requests waiting for discovery: `(request_id, due)`.
    held: Vec<(u32, Instant)>,
}

/// Binds the socket now (so a bad path fails the start) and runs the thread.
pub fn spawn_control(
    path: &Path,
    handle: CoreHandle,
) -> Result<JoinHandle<Result<(), CoreError>>, CoreError> {
    let listener = Listener::bind(path)?;
    std::thread::Builder::new()
        .name("notele-ctl".into())
        .spawn(move || run_control(listener, &handle))
        .map_err(|e| CoreError::Thread(format!("spawning notele-ctl: {e}")))
}

/// The control loop: returns when the core stops. Dropping the listener
/// removes the socket file.
pub fn run_control(listener: Listener, h: &CoreHandle) -> Result<(), CoreError> {
    let mut clients: Vec<Client> = Vec::new();
    let mut next_id = 1u64;
    let mut msgs: Vec<Msg> = Vec::new();
    let mut last_push = std::time::Instant::now();
    while !h.aux_stopped() {
        // New clients.
        loop {
            match listener.accept() {
                Ok(Some(conn)) => {
                    if clients.len() >= MAX_CLIENTS {
                        eprintln!(
                            "notele-video: {}",
                            log_code::format([
                                log_code::CONTROL_CLIENT_LIMIT,
                                MAX_CLIENTS as u64 + 1,
                                0,
                                0
                            ])
                        );
                        drop(conn);
                    } else {
                        clients.push(Client {
                            conn,
                            active: false,
                            id: next_id,
                            held: Vec::with_capacity(MAX_HELD_LISTS),
                        });
                        next_id += 1;
                    }
                }
                Ok(None) => break,
                Err(e) => return Err(CoreError::Ipc(e)),
            }
        }
        // Requests.
        let push_counters = last_push.elapsed() >= COUNTERS_PERIOD;
        if push_counters {
            last_push = std::time::Instant::now();
        }
        let counters_payload = push_counters.then(|| {
            encode_counters(&CountersMsg {
                run: h.run().0,
                counters: h.counters(),
            })
        });
        let mut i = 0;
        while i < clients.len() {
            let keep = serve(h, &mut clients[i], &mut msgs, counters_payload.as_deref());
            if keep {
                i += 1;
            } else {
                clients.swap_remove(i);
            }
        }
        std::thread::sleep(POLL);
    }
    drop(listener);
    Ok(())
}

/// Sends one reply; `false` = drop the client.
fn send_reply(h: &CoreHandle, c: &mut Client, reply: &Reply) -> bool {
    match c.conn.send(MsgKind::VCORE_REPLY, &encode_reply(reply)) {
        Ok(_) => true,
        Err(Error::Full { queued, .. }) => {
            h.bump(counter::CONTROL_REFUSED);
            eprintln!(
                "notele-video: {}",
                log_code::format([log_code::CONTROL_REFUSED, queued as u64, c.id, 0])
            );
            false
        }
        Err(_) => false,
    }
}

/// One client's turn; `false` = drop the client.
fn serve(h: &CoreHandle, c: &mut Client, msgs: &mut Vec<Msg>, counters: Option<&[u8]>) -> bool {
    msgs.clear();
    match c.conn.recv(msgs) {
        Ok(_) => {}
        Err(_) => return false,
    }
    for m in msgs.iter() {
        if m.kind != MsgKind::VCORE_REQUEST {
            continue;
        }
        c.active = true;
        let answer = match decode_request(&m.payload) {
            Ok(req) => handle_request(h, &req),
            Err(_) => Answer::Now(Reply::new(
                Reader::new(&m.payload).u32().unwrap_or(0),
                result::BAD_REQUEST,
            )),
        };
        let reply = match answer {
            Answer::Now(r) => r,
            Answer::Later { request_id, at } if c.held.len() < MAX_HELD_LISTS => {
                c.held.push((request_id, at));
                continue;
            }
            // Too many held: answer with what discovery knows now.
            Answer::Later { request_id, .. } => list_reply(h, request_id),
        };
        if !send_reply(h, c, &reply) {
            return false;
        }
    }
    // Held lists whose discovery time is up.
    let now = Instant::now();
    let mut i = 0;
    while i < c.held.len() {
        let (request_id, at) = c.held[i];
        if now < at {
            i += 1;
            continue;
        }
        c.held.swap_remove(i);
        if !send_reply(h, c, &list_reply(h, request_id)) {
            return false;
        }
    }
    if c.active
        && let Some(p) = counters
        && c.conn.send(MsgKind::VIDEO_COUNTERS, p).is_err()
    {
        return false;
    }
    c.conn.flush().is_ok()
}

/// A one-shot client (card M4-07 review F6; `notele-video --control`):
/// connects to the socket at `path`, sends one request and waits up to
/// `timeout` for its reply (counters pushes are skipped).
pub fn request_once(
    path: &Path,
    command: u8,
    arg: Option<&str>,
    timeout: Duration,
) -> Result<Reply, String> {
    let mut conn =
        Conn::connect(path).map_err(|e| format!("connecting to {}: {e}", path.display()))?;
    let id = 1u32;
    conn.send(MsgKind::VCORE_REQUEST, &encode_request(id, command, arg))
        .map_err(|e| format!("sending the request: {e}"))?;
    let t = Instant::now();
    let mut msgs: Vec<Msg> = Vec::new();
    loop {
        conn.flush()
            .map_err(|e| format!("sending the request: {e}"))?;
        msgs.clear();
        conn.recv(&mut msgs)
            .map_err(|e| format!("reading the reply: {e}"))?;
        for m in &msgs {
            if m.kind == MsgKind::VCORE_REPLY {
                let r = decode_reply(&m.payload).map_err(|e| format!("bad reply: {e:?}"))?;
                if r.request_id == id {
                    return Ok(r);
                }
            }
        }
        if t.elapsed() > timeout {
            return Err(format!("no reply within {timeout:?}"));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// A status as `key=value` lines, for people and scripts.
pub fn status_text(s: &VcoreStatus) -> String {
    use std::fmt::Write as _;
    let mut t = String::new();
    let _ = writeln!(t, "run={}", s.run);
    let _ = writeln!(t, "state={}", s.state);
    let _ = writeln!(t, "latency_frames={}", s.latency_frames);
    let _ = writeln!(t, "mix_enabled={}", s.mix_enabled);
    let _ = writeln!(
        t,
        "input_signal={}",
        super::events::signal::name(u64::from(s.input_signal))
    );
    let _ = writeln!(t, "last_frame_plus_1={}", s.last_frame_plus_1);
    for (name, v) in counter::NAMES.iter().zip(s.counters.iter()) {
        let _ = writeln!(t, "{name}={v}");
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_and_reply_round_trip() {
        let r = decode_request(&encode_request(7, command::STATUS, None)).unwrap();
        assert_eq!(
            r,
            Request {
                request_id: 7,
                command: command::STATUS,
                arg: None
            }
        );
        let r = decode_request(&encode_request(8, command::SELECT_SOURCE, Some("cam 2"))).unwrap();
        assert_eq!(r.arg.as_deref(), Some("cam 2"));
        // A select without its string, or trailing bytes, is malformed.
        assert!(decode_request(&encode_request(9, command::SELECT_SOURCE, None)).is_err());
        assert!(decode_request(&encode_request(9, command::STATUS, Some("x"))).is_err());
        assert!(decode_request(&[1, 2]).is_err());

        let mut counters = [0u64; STATUS_COUNTERS];
        counters[12] = 3;
        let mut reply = Reply::new(7, result::OK);
        reply.status = Some(VcoreStatus {
            run: 99,
            state: 2,
            latency_frames: 4,
            mix_enabled: false,
            input_signal: 1,
            last_frame_plus_1: 120,
            counters,
        });
        let bytes = encode_reply(&reply);
        assert_eq!(bytes.len(), 4 + 1 + 1 + 8 + 4 + 4 + 1 + 1 + 8 + 16 * 8);
        assert_eq!(decode_reply(&bytes).unwrap(), reply);
        let bare = Reply::new(1, result::NOT_AVAILABLE);
        assert_eq!(decode_reply(&encode_reply(&bare)).unwrap(), bare);
        assert!(decode_reply(&bytes[..bytes.len() - 1]).is_err());
        let mut list = Reply::new(2, result::OK);
        list.sources = Some(vec![
            (
                "HOST (Cam 1)".to_owned(),
                "ndi://cam1.example:5961".to_owned(),
            ),
            ("HOST (Cam 2)".to_owned(), String::new()),
        ]);
        assert_eq!(decode_reply(&encode_reply(&list)).unwrap(), list);
        let mut empty = Reply::new(3, result::OK);
        empty.sources = Some(Vec::new());
        assert_eq!(decode_reply(&encode_reply(&empty)).unwrap(), empty);
        let mut failed = Reply::new(4, result::FAILED);
        failed.text = Some("NDI unavailable: no plugin".to_owned());
        assert_eq!(decode_reply(&encode_reply(&failed)).unwrap(), failed);
        // An unknown body tag is refused.
        assert!(decode_reply(&[0, 0, 0, 1, 0, 9]).is_err());
        let cm = CountersMsg { run: 5, counters };
        assert_eq!(decode_counters(&encode_counters(&cm)).unwrap(), cm);
    }
}
