//! The video core's local control socket (SPEC §13.4): status, mix enable
//! and disable (emergency clean), and the source commands card M4-07 fills
//! in. One non-RT thread (`notele-ctl`); nothing here touches an RT thread.
//!
//! Request (`MsgKind::VCORE_REQUEST`, [`wire`] payload): `u32 request_id,
//! u8 command`, then for [`command::SELECT_SOURCE`] a string. Reply
//! (`MsgKind::VCORE_REPLY`): `u32 request_id, u8 result`, then for status
//! and the mix commands a [`VcoreStatus`]. Every 100 ms each client that has
//! sent a request also gets `MsgKind::VIDEO_COUNTERS` (newest wins):
//! `u64 run, 16 x u64 counters`.
//!
//! `Error::Full` on a reply is never ignored: counter 12 is bumped, a line
//! is logged and that client is closed. An ordered reply is never dropped
//! silently and the core never waits for a client.
//!
//! The request, reply and counters encodings live in
//! [`notele_ipc::vcore`] (shared with the control process) and are
//! re-exported here.

use std::path::Path;
use std::thread::JoinHandle;
use std::time::Duration;

use notele_ipc::msg::Msg;
use notele_ipc::wire::Reader;
use notele_ipc::{Conn, Error, Listener, MsgKind};

// The codec is shared with the control process (card M5-10, SPEC §16).
pub use notele_ipc::vcore::{
    CountersMsg, Reply, Request, VcoreStatus, command, decode_counters, decode_reply,
    decode_request, encode_counters, encode_reply, encode_request, result,
};

use super::core::{CoreError, CoreHandle, counter, log_code};

/// Most clients at once; a further one is closed at once.
pub const MAX_CLIENTS: usize = 8;
/// How often the thread polls its clients.
pub const POLL: Duration = Duration::from_millis(5);
/// How often counters are pushed to active clients.
pub const COUNTERS_PERIOD: Duration = Duration::from_millis(100);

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

/// Answers one request; the reply is encoded by the caller.
pub fn handle_request(h: &CoreHandle, req: &Request) -> Reply {
    let (result, status) = match req.command {
        command::STATUS => (result::OK, Some(status_of(h))),
        command::MIX_ENABLE => {
            h.set_mix_enabled(true);
            (result::OK, Some(status_of(h)))
        }
        command::MIX_DISABLE => {
            h.set_mix_enabled(false);
            (result::OK, Some(status_of(h)))
        }
        command::LIST_SOURCES | command::SELECT_SOURCE => (result::NOT_AVAILABLE, None),
        _ => (result::BAD_REQUEST, None),
    };
    Reply {
        request_id: req.request_id,
        result,
        status,
    }
}

struct Client {
    conn: Conn,
    /// Has sent at least one request: gets the counters push.
    active: bool,
    id: u64,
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
        let reply = match decode_request(&m.payload) {
            Ok(req) => handle_request(h, &req),
            Err(_) => Reply {
                request_id: Reader::new(&m.payload).u32().unwrap_or(0),
                result: result::BAD_REQUEST,
                status: None,
            },
        };
        match c.conn.send(MsgKind::VCORE_REPLY, &encode_reply(&reply)) {
            Ok(_) => {}
            Err(Error::Full { queued, .. }) => {
                h.bump(counter::CONTROL_REFUSED);
                eprintln!(
                    "notele-video: {}",
                    log_code::format([log_code::CONTROL_REFUSED, queued as u64, c.id, 0])
                );
                return false;
            }
            Err(_) => return false,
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
