//! The TCP server: accepts connections, one thread each, parses requests
//! (`crate::http`), checks the bearer token, routes through [`Hub::handle`],
//! upgrades `GET /api/v1/events` to the event socket (`crate::ws`). A
//! background thread polls the video core (status at 10 Hz) and the render
//! link (100 Hz), pushes changes to subscribers and writes the control
//! status block. Blocking I/O with timeouts throughout; no async runtime.

use std::io::{BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use notele_core::time::RunId;
use notele_ipc::status::STATUS_COUNTERS;
use notele_ipc::{ProcessRole, StatusWriter};

use crate::api::{CoreTurns, Hub, Pending, Step, Ticket, Turn, api_path, run_core};
use crate::gpu::Sampler;
use crate::http::{Request, Response, read_request, write_response};
use crate::live::{CommitGuard, LiveState, LiveTrack, Saved, StateSaver, default_token};
use crate::vcore::VcoreClient;
use crate::ws::{
    Incoming, MessageReader, WsError, handshake_response, write_close, write_pong, write_text,
};

/// Most HTTP connections served at once (Companion, the app, a browser).
pub const MAX_CONNECTIONS: usize = 32;
/// Idle keep-alive timeout per connection.
pub const KEEP_ALIVE: Duration = Duration::from_secs(60);
/// Read timeout while a request is in flight.
pub const REQUEST_READ: Duration = Duration::from_secs(10);
/// How often the background thread asks the video core for status.
pub const VCORE_PERIOD: Duration = Duration::from_millis(100);
/// How often the render link is polled.
pub const RENDER_PERIOD: Duration = Duration::from_millis(10);
/// Event socket `metrics` period.
pub const METRICS_PERIOD: Duration = Duration::from_secs(1);
/// How often the video core's RT report is asked for (D-075).
pub const RT_PERIOD: Duration = Duration::from_secs(1);
/// How often a failed live-state write is tried again (D-068 i).
pub const STATE_RETRY: Duration = Duration::from_secs(1);

/// What the server needs to run.
pub struct ServerConfig {
    pub bind: SocketAddr,
    /// The bearer token; `None` = no authentication (loopback only, by the
    /// config check).
    pub token: Option<String>,
    /// Web origins (`scheme://host[:port]`, lower case) whose pages may use
    /// the API from a browser. A request or WebSocket upgrade carrying an
    /// `Origin` header not in this list is refused (403) before anything
    /// else; one carrying none (Companion, curl) is unaffected. Empty =
    /// no browser page may call the API.
    pub cors_origins: Vec<String>,
    pub shm_prefix: Option<String>,
    /// The live take state file (`[state] file`, D-068 i): written after
    /// every request that changes what is taken or the output mode, before
    /// the reply and off the hub lock. `None`: not saved.
    pub state_file: Option<PathBuf>,
    /// The commit token of `state_file` (review r5); `None` = the default
    /// ([`default_token`]).
    pub state_token: Option<PathBuf>,
    /// Write commit tokens (`false` when restoring is disabled for the run,
    /// [`crate::live::check_token_location`]; publishes still unlink).
    pub state_write_tokens: bool,
    /// A CLEAN was restored at start: send MIX_DISABLE to the core again,
    /// ordered before every request's core command (review r3 F2).
    pub reassert_clean: bool,
}

/// A running server.
pub struct Server {
    pub local_addr: SocketAddr,
    stop: Arc<AtomicBool>,
    accept_thread: Option<JoinHandle<()>>,
    poll_thread: Option<JoinHandle<()>>,
    pub hub: Arc<Mutex<Hub>>,
}

struct Shared {
    hub: Arc<Mutex<Hub>>,
    token: Option<String>,
    cors_origins: Vec<String>,
    stop: Arc<AtomicBool>,
    connections: AtomicUsize,
    /// The live-state writer, behind its own lock (never the hub's).
    saver: Option<Arc<Mutex<StateSaver>>>,
}

impl Server {
    /// Binds and starts the threads. Fails if the port or the status block
    /// cannot be had.
    pub fn start(cfg: ServerConfig, mut hub: Hub) -> Result<Server, String> {
        let listener =
            TcpListener::bind(cfg.bind).map_err(|e| format!("bind {}: {e}", cfg.bind))?;
        let local_addr = listener.local_addr().map_err(|e| e.to_string())?;
        // Blocking accept: a connection is served the moment it arrives (a
        // polled accept costs a sleep quantum per request, 5 to 15 ms on
        // macOS). `stop()` wakes the thread by connecting to the port.
        let status = match &cfg.shm_prefix {
            Some(prefix) => {
                let names = notele_ipc::names::ShmNames::new(prefix).map_err(|e| e.to_string())?;
                let (w, _attach) = StatusWriter::open_or_create(
                    &names.status(ProcessRole::Control, None),
                    ProcessRole::Control,
                    None,
                )
                .map_err(|e| format!("status block: {e}"))?;
                Some(w)
            }
            None => None,
        };
        let guard = cfg.state_file.as_ref().map(|p| {
            let token = cfg.state_token.clone().unwrap_or_else(|| default_token(p));
            Arc::new(CommitGuard::new(p, token, cfg.state_write_tokens))
        });
        let saver = cfg
            .state_file
            .map(|p| Arc::new(Mutex::new(StateSaver::new(p, guard.clone()))));
        // The restored CLEAN's core turn is drawn before any request thread
        // exists, so every request's core command is served after it (the
        // turns are FIFO): a NORMAL pressed during start-up enables the mix
        // after this disable, never before it (review r3 F2).
        let reassert = cfg
            .reassert_clean
            .then(|| (CoreTurns::draw(&hub.turns), hub.vcore.clone()));
        if saver.is_some() && hub.live.is_none() {
            // Nothing restored: the first poll writes the state control
            // starts in over whatever the file held (crate::live).
            hub.live = Some(LiveTrack::default());
        }
        if let (Some(g), Some(t)) = (&guard, hub.live.as_mut()) {
            t.set_guard(g.clone());
        }
        if reassert.is_some() {
            // The restored CLEAN's MIX_DISABLE is an output operation in
            // flight until its reply (review r6 N4).
            hub.output_op_started(crate::now_ms());
        }
        let hub = Arc::new(Mutex::new(hub));
        let stop = Arc::new(AtomicBool::new(false));
        let shared = Arc::new(Shared {
            hub: hub.clone(),
            token: cfg.token,
            cors_origins: cfg.cors_origins,
            stop: stop.clone(),
            connections: AtomicUsize::new(0),
            saver: saver.clone(),
        });
        if let Some((ticket, vcore)) = reassert {
            let h = hub.clone();
            std::thread::Builder::new()
                .name("notele-reassert".into())
                .spawn(move || reassert_clean(&h, ticket, vcore.as_ref()))
                .map_err(|e| e.to_string())?;
        }
        let accept_shared = shared.clone();
        let accept_thread = std::thread::Builder::new()
            .name("notele-http".into())
            .spawn(move || accept_loop(listener, accept_shared))
            .map_err(|e| e.to_string())?;
        let poll_hub = hub.clone();
        let poll_stop = stop.clone();
        let poll_thread = std::thread::Builder::new()
            .name("notele-poll".into())
            .spawn(move || poll_loop(poll_hub, poll_stop, status, saver))
            .map_err(|e| e.to_string())?;
        Ok(Server {
            local_addr,
            stop,
            accept_thread: Some(accept_thread),
            poll_thread: Some(poll_thread),
            hub,
        })
    }

    /// Asks the threads to stop and waits for them (open connections end at
    /// their next read timeout or request).
    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.accept_thread.take() {
            // Wake the blocking accept; the loop sees the flag and ends.
            if let Ok(s) = TcpStream::connect_timeout(&self.local_addr, Duration::from_millis(200))
            {
                drop(s);
            }
            let _ = t.join();
        }
        if let Some(t) = self.poll_thread.take() {
            let _ = t.join();
        }
    }

    /// Blocks until `stop` is set (by a signal handler) and the threads end.
    pub fn wait(&mut self) {
        while !self.stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(50));
        }
        self.stop();
    }

    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        self.stop.clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

fn accept_loop(listener: TcpListener, shared: Arc<Shared>) {
    while !shared.stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((stream, peer)) => {
                if shared.connections.load(Ordering::SeqCst) >= MAX_CONNECTIONS {
                    let mut s = stream;
                    let _ = write_response(
                        &mut s,
                        &Response::json_error(503, "busy", "too many connections", None),
                        true,
                    );
                    continue;
                }
                shared.connections.fetch_add(1, Ordering::SeqCst);
                let conn_shared = shared.clone();
                let spawned = std::thread::Builder::new()
                    .name(format!("notele-conn-{}", peer.port()))
                    .spawn(move || {
                        serve_connection(stream, &conn_shared);
                        conn_shared.connections.fetch_sub(1, Ordering::SeqCst);
                    });
                if spawned.is_err() {
                    shared.connections.fetch_sub(1, Ordering::SeqCst);
                }
            }
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Constant-time comparison of the presented token with the configured one.
fn token_ok(presented: &str, expected: &str) -> bool {
    let a = presented.as_bytes();
    let b = expected.as_bytes();
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i % b.len().max(1)).copied().unwrap_or(0);
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

fn authorised(req: &Request, token: Option<&str>) -> bool {
    let Some(expected) = token else {
        return true;
    };
    match req.header("authorization") {
        Some(v) => match v.split_once(' ') {
            Some((scheme, t)) if scheme.eq_ignore_ascii_case("bearer") => {
                token_ok(t.trim(), expected)
            }
            _ => false,
        },
        None => false,
    }
}

/// What the request's `Origin` header says about where it came from.
#[derive(Debug, Clone, PartialEq, Eq)]
enum OriginCheck {
    /// No `Origin` header: not a browser page (Companion, curl, the app).
    Absent,
    /// A browser page on a listed origin; echo it in
    /// `Access-Control-Allow-Origin`.
    Allowed(String),
    /// A browser page on any other origin (a web page open on the control
    /// host is the attacker here: the default loopback bind has no token).
    Forbidden(String),
}

/// Browsers send `Origin` on every cross-origin request, on every POST and
/// on every WebSocket upgrade; the comparison is ASCII case-insensitive on
/// the whole serialised origin (`scheme://host[:port]`). A request with
/// more than one `Origin` header is refused outright: no browser sends
/// that, and the gate must not depend on which copy a reader picks.
fn origin_check(req: &Request, allowed: &[String]) -> OriginCheck {
    let mut origins = req
        .headers
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("origin"))
        .map(|(_, v)| v.as_str());
    let first = origins.next();
    if origins.next().is_some() {
        return OriginCheck::Forbidden("(more than one Origin header)".to_owned());
    }
    match first {
        None => OriginCheck::Absent,
        Some(o) => {
            let o = o.trim();
            if allowed.iter().any(|a| a.eq_ignore_ascii_case(o)) {
                OriginCheck::Allowed(o.to_owned())
            } else {
                OriginCheck::Forbidden(o.to_owned())
            }
        }
    }
}

/// Adds the CORS headers for an allowed origin; a request without one gets
/// none (there is no `*`).
fn with_cors(resp: Response, origin: Option<&str>, preflight: bool) -> Response {
    let Some(o) = origin else {
        return resp;
    };
    let resp = resp
        .with_header("Access-Control-Allow-Origin", o)
        .with_header("Vary", "Origin");
    if preflight {
        resp.with_header("Access-Control-Allow-Methods", "GET, POST, PUT, OPTIONS")
            .with_header(
                "Access-Control-Allow-Headers",
                "Authorization, Content-Type",
            )
    } else {
        resp
    }
}

fn serve_connection(stream: TcpStream, shared: &Shared) {
    let t_accept = Instant::now();
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(KEEP_ALIVE));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let Ok(read_side) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_side);
    let mut writer = stream;
    loop {
        if shared.stop.load(Ordering::SeqCst) {
            return;
        }
        let req = match read_request(&mut reader) {
            Ok(r) => r,
            Err(e) => {
                if let Some(resp) = e.response() {
                    let _ = write_response(&mut writer, &resp, true);
                }
                return;
            }
        };
        let t_read = Instant::now();
        let _ = writer.set_read_timeout(Some(REQUEST_READ));
        let close = req.wants_close();
        // Origin first: a browser page on an unlisted origin gets nothing,
        // not a preflight, not a 401 to probe, not an event socket.
        let origin = match origin_check(&req, &shared.cors_origins) {
            OriginCheck::Absent => None,
            OriginCheck::Allowed(o) => Some(o),
            OriginCheck::Forbidden(o) => {
                log(&format!(
                    "refused {} {} from origin {:?}: not in [api] cors_origins",
                    req.method,
                    req.path,
                    o.chars().take(128).collect::<String>()
                ));
                let resp = Response::json_error(
                    403,
                    "forbidden_origin",
                    "this web origin may not use the API; list it in [api] cors_origins",
                    None,
                );
                let _ = write_response(&mut writer, &resp, true);
                return;
            }
        };
        if req.method == "OPTIONS" {
            let resp = with_cors(
                Response::new(204, "text/plain", Vec::new())
                    .with_header("Allow", "GET, POST, PUT, OPTIONS"),
                origin.as_deref(),
                true,
            );
            if write_response(&mut writer, &resp, close).is_err() || close {
                return;
            }
            continue;
        }
        if !authorised(&req, shared.token.as_deref()) {
            let resp = with_cors(
                Response::json_error(401, "unauthorized", "a bearer token is required", None)
                    .with_header("WWW-Authenticate", "Bearer"),
                origin.as_deref(),
                false,
            );
            let _ = write_response(&mut writer, &resp, true);
            return;
        }
        let Some(path) = api_path(&req.path) else {
            let resp = with_cors(
                Response::json_error(
                    404,
                    "not_found",
                    "paths are under /api/v1 (see /api/v1/openapi.json)",
                    None,
                ),
                origin.as_deref(),
                false,
            );
            if write_response(&mut writer, &resp, close).is_err() || close {
                return;
            }
            continue;
        };
        if path == "/events" && req.method == "GET" && req.is_websocket_upgrade() {
            let resp = handshake_response(&req);
            if resp.status != 101 {
                let _ = write_response(&mut writer, &resp, true);
                return;
            }
            if write_response(&mut writer, &resp, false).is_err() {
                return;
            }
            serve_events(reader, writer, shared);
            return;
        }
        // The state step, under the hub lock; then any core command outside
        // it (a stalled core must not hold up /health or the next CLEAN's
        // render publish), in request order; then the reply step.
        let now = crate::now_ms();
        let (step, mut save) = {
            let Some(mut hub) = lock_hub(shared, &mut writer) else {
                return;
            };
            let step = hub.begin(&req, path, now);
            hub.push_events(now);
            let save = hub.live_change(now);
            let step = match step {
                Step::Done(r, o) => Ok((r, o)),
                Step::Core { pending, ticket } => Err((pending, ticket, hub.vcore.clone())),
            };
            (step, save)
        };
        let mut t_core = None;
        let (resp, outcome) = match step {
            Ok(done) => done,
            Err((pending, ticket, vcore)) => {
                let t0 = Instant::now();
                let result = {
                    let _turn = Turn::take(ticket);
                    run_core(vcore.as_ref(), &pending)
                };
                t_core = Some(t0.elapsed());
                let now = crate::now_ms();
                let Some(mut hub) = lock_hub(shared, &mut writer) else {
                    return;
                };
                let out = hub.finish(pending, result, now);
                hub.push_events(now);
                if let Some(s) = hub.live_change(now) {
                    save = Some(s);
                }
                out
            }
        };
        // The live state is on disk before the reply says the request was
        // done (D-068 i), written outside the hub lock.
        if let (Some(saver), Some((generation, state))) = (&shared.saver, &save) {
            persist(saver, &shared.hub, *generation, state);
        }
        let t_handled = Instant::now();
        let resp = with_cors(resp, origin.as_deref(), false);
        let written = write_response(&mut writer, &resp, close);
        if trace_enabled() {
            log(&format!(
                "{} {} -> {} in {:.2} ms (accept->request {:.2}, handle {:.2}{}, write {:.2}){}",
                req.method,
                req.path,
                resp.status,
                t_accept.elapsed().as_secs_f64() * 1e3,
                (t_read - t_accept).as_secs_f64() * 1e3,
                (t_handled - t_read).as_secs_f64() * 1e3,
                t_core.map_or(String::new(), |d| format!(
                    " of which core {:.2}",
                    d.as_secs_f64() * 1e3
                )),
                t_handled.elapsed().as_secs_f64() * 1e3,
                if outcome.scene_changed {
                    " scene changed"
                } else {
                    ""
                },
            ));
        }
        if written.is_err() || close {
            return;
        }
        let _ = writer.set_read_timeout(Some(KEEP_ALIVE));
    }
}

/// Locks the hub; on a poisoned lock answers 500 and gives up the
/// connection.
fn lock_hub<'a>(
    shared: &'a Shared,
    writer: &mut TcpStream,
) -> Option<std::sync::MutexGuard<'a, Hub>> {
    match shared.hub.lock() {
        Ok(h) => Some(h),
        Err(_) => {
            let _ = write_response(
                writer,
                &Response::json_error(500, "internal", "state lock poisoned", None),
                true,
            );
            None
        }
    }
}

/// `NOTELE_CONTROL_TRACE=1` logs one line per request with its timings.
fn trace_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("NOTELE_CONTROL_TRACE").is_some_and(|v| v == "1"))
}

/// The event socket: pushes subscriber messages, answers pings, ends on
/// close or error.
fn serve_events(mut reader: BufReader<TcpStream>, mut writer: TcpStream, shared: &Shared) {
    let rx: mpsc::Receiver<String> = match shared.hub.lock() {
        Ok(mut h) => h.subscribe(crate::now_ms()),
        Err(_) => return,
    };
    let _ = reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(20)));
    let mut frames = MessageReader::new();
    loop {
        if shared.stop.load(Ordering::SeqCst) {
            let _ = write_close(&mut writer, 1001, "server stopping");
            return;
        }
        // Outgoing first.
        loop {
            match rx.try_recv() {
                Ok(m) => {
                    if write_text(&mut writer, &m).is_err() {
                        return;
                    }
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    let _ = write_close(&mut writer, 1001, "server stopping");
                    return;
                }
            }
        }
        // Incoming (20 ms timeout).
        match frames.read(&mut reader) {
            Ok(Incoming::Ping(p)) => {
                if write_pong(&mut writer, &p).is_err() {
                    return;
                }
            }
            Ok(Incoming::Close(code, _)) => {
                let _ = write_close(&mut writer, code.unwrap_or(1000), "");
                return;
            }
            Ok(Incoming::Text(t)) if t.trim() == "ping" => {
                if write_text(&mut writer, "{\"type\":\"pong\"}").is_err() {
                    return;
                }
            }
            Ok(_) => {}
            Err(WsError::Timeout) => {}
            Err(WsError::TooLarge) => {
                let _ = write_close(&mut writer, 1009, "message too large");
                return;
            }
            Err(WsError::Protocol(m)) => {
                let _ = write_close(&mut writer, 1002, m);
                return;
            }
            Err(_) => return,
        }
    }
}

/// Sends the restored CLEAN to the core again in its reserved turn, then
/// records the reply like a CLEAN press's.
fn reassert_clean(hub: &Mutex<Hub>, ticket: Ticket, vcore: Option<&Arc<Mutex<VcoreClient>>>) {
    let pending = Pending::MixDisable { changed: false };
    let result = {
        let _turn = Turn::take(ticket);
        run_core(vcore, &pending)
    };
    match &result {
        Ok(_) => log("live state: CLEAN restored and sent to the video core again (mix disabled)"),
        Err(e) => log(&format!(
            "live state: CLEAN restored but the video core did not confirm the mix disable: {e}"
        )),
    }
    if let Ok(mut h) = hub.lock() {
        let now = crate::now_ms();
        let _ = h.finish(pending, result, now);
        h.push_events(now);
    }
}

/// Writes one live state (newest generation only) and tells control how it
/// went. The outcome is applied under the hub lock with its generation
/// (review r6 N1): the saver's lock is released first, so a completion can
/// arrive after a newer one, and a late commit must not clear a newer
/// failure, nor a late failure a newer commit. A skipped, superseded or
/// deferred save says nothing about the newest state (R8, N4).
fn persist(saver: &Mutex<StateSaver>, hub: &Mutex<Hub>, generation: u64, state: &LiveState) {
    let (r, _path) = match saver.lock() {
        Ok(mut s) => (s.save(generation, state), s.path.clone()),
        Err(_) => (
            Err("the state writer's lock is poisoned".to_owned()),
            PathBuf::new(),
        ),
    };
    #[cfg(test)]
    tests::persist_pause(&_path, generation);
    let Ok(mut h) = hub.lock() else {
        return;
    };
    let now = crate::now_ms();
    let alarms = |h: &Hub| {
        (
            h.control.state_not_saved().is_some(),
            h.control.state_token_not_cleared().is_some(),
        )
    };
    let before = alarms(&h);
    h.control.note_save_reported(generation);
    match r {
        Ok(Saved::Committed) => h.control.note_committed(now, generation),
        Ok(Saved::Superseded | Saved::Skipped | Saved::Deferred) => {}
        Err(e) => h.control.note_save_failed(now, generation, e),
    }
    if alarms(&h) != before {
        h.push_events(now);
    }
}

fn poll_loop(
    hub: Arc<Mutex<Hub>>,
    stop: Arc<AtomicBool>,
    mut status: Option<StatusWriter>,
    saver: Option<Arc<Mutex<StateSaver>>>,
) {
    let mut last_state_try = Instant::now();
    let mut last_vcore = Instant::now() - VCORE_PERIOD;
    let mut last_rt = Instant::now() - RT_PERIOD;
    let mut last_metrics = Instant::now();
    let mut last_status = Instant::now() - Duration::from_millis(100);
    let run = RunId(u64::from(std::process::id()));
    // The video-core client, shared with the request handlers (api::Hub),
    // and the GPU clock watch's sampler thread when the config has one.
    let (vcore, sampler) = match hub.lock() {
        Ok(h) => (
            h.vcore.clone(),
            h.control.gpu().watch.as_ref().and_then(Sampler::start),
        ),
        Err(_) => return,
    };
    while !stop.load(Ordering::SeqCst) {
        let now = crate::now_ms();
        // Video core: status at 10 Hz, pushes drained in between. The round
        // trip happens outside the hub lock so a request (CLEAN above all)
        // never queues behind it.
        let mut vcore_result: Option<Result<notele_ipc::vcore::Reply, crate::vcore::VcoreError>> =
            None;
        let mut rt_result: Option<Result<notele_ipc::vcore::Reply, crate::vcore::VcoreError>> =
            None;
        if let Some(vc) = &vcore
            && let Ok(mut vc) = vc.lock()
        {
            if last_vcore.elapsed() >= VCORE_PERIOD {
                last_vcore = Instant::now();
                vcore_result = Some(vc.status());
                // The RT report once a second (D-075), in the same
                // round trip window, outside the hub lock.
                if last_rt.elapsed() >= RT_PERIOD
                    && vcore_result.as_ref().is_some_and(Result::is_ok)
                {
                    last_rt = Instant::now();
                    rt_result = Some(vc.rt_status());
                }
            } else {
                // Counters pushes refresh nothing yet; a full status comes
                // at the next tick.
                let _ = vc.poll();
            }
        }
        let save = {
            let Ok(mut h) = hub.lock() else {
                return;
            };
            match vcore_result {
                Some(Ok(r)) => h.control.note_vcore(now, r.status),
                Some(Err(e)) => {
                    // A core that is gone or restarting has no RT state.
                    if e.is_connection() {
                        h.note_core_rt_error(now, &e);
                    }
                    h.control.note_vcore_error(now, e.to_string());
                }
                None => {}
            }
            match rt_result {
                Some(Ok(r)) => h.note_core_rt(now, r.rt),
                // Gone, restarting, or an older core that does not know
                // RT_STATUS: unknown at once.
                Some(Err(e)) => h.note_core_rt_error(now, &e),
                None => {}
            }
            // Render link: accept, read reports, publish on connect.
            let snapshot = h.control.snapshot();
            let thresholds = h.control.thresholds();
            let mut gate_changed = false;
            if let Some(link) = &mut h.render
                && let Ok(p) = link.poll(&snapshot, &thresholds)
            {
                let connected = link.client_count() > 0;
                if p.connected > 0 || p.dropped > 0 {
                    h.control.note_render_connected(now, connected);
                }
                if let Some(r) = p.report {
                    gate_changed = h.control.note_gate_report(now, r);
                }
                if let Some(health) = p.health {
                    h.control.note_render_health(now, health);
                }
                if let Some(rt) = p.rt {
                    h.note_render_rt(now, Some(rt));
                }
            }
            if let Some(s) = &sampler {
                for r in s.drain() {
                    h.control.note_gpu(now, r);
                }
            }
            if gate_changed {
                h.push_gate();
            }
            h.push_events(now);
            if last_metrics.elapsed() >= METRICS_PERIOD {
                last_metrics = Instant::now();
                h.push_metrics(now);
            }
            if last_status.elapsed() >= Duration::from_millis(100)
                && let Some(w) = &mut status
            {
                last_status = Instant::now();
                let mut counters = [0u64; STATUS_COUNTERS];
                // 0 revision, 1 taken, 2 clean, 3 alarms, 4 video core
                // connected, 5 render connected, 6 GPU slow, 7 GPU memory
                // clock in MHz (0 = no reading; card t_18ac951a), 8 the
                // channel's RT state (0 unknown, 1 off, 2 starting, 3
                // complete, 4 incomplete; D-075).
                counters[0] = h.control.revision();
                counters[1] = h.control.taken().len() as u64;
                counters[2] = u64::from(h.control.output() == crate::state::OutputMode::Clean);
                counters[3] = h.control.alarms(now).len() as u64;
                counters[4] = u64::from(h.control.vcore().connected);
                counters[5] = u64::from(h.control.render().connected);
                counters[6] = u64::from(h.control.gpu().slow());
                counters[7] = h
                    .control
                    .gpu()
                    .last
                    .as_ref()
                    .map_or(0, |s| u64::from(s.mem_clock_mhz));
                counters[8] = h.control.rt().state_code();
                let _ = w.beat(run, 1, None, &counters);
            }
            // Once a second while the newest announced generation is not
            // committed (a failed save, a token that could not be written
            // or unlinked, a deferred commit): the current state is
            // published, saved and committed again (review r6 N1).
            if h.state_retry_due() && last_state_try.elapsed() >= STATE_RETRY {
                last_state_try = Instant::now();
                if let Some(t) = h.live.as_mut() {
                    t.forget();
                }
            }
            h.live_change(now)
        };
        if let (Some(saver), Some((generation, state))) = (&saver, &save) {
            persist(saver, &hub, *generation, state);
        }
        std::thread::sleep(RENDER_PERIOD);
    }
}

/// Writes one line to stderr with the process name, as the other processes
/// do.
pub fn log(line: &str) {
    let _ = writeln!(std::io::stderr(), "notele-control: {line}");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R8 (review r5): three changes handed out as generations 1 to 3;
    /// 2 is saved (superseded by 3), 3 fails, then the older 1 finishes
    /// (skipped). Through `persist` the alarm stays and nothing is
    /// committed; the poll's retry saves and commits the newest, and only
    /// then the alarm clears and the token vouches for it.
    #[test]
    fn a_skipped_older_save_never_clears_the_alarm() {
        use crate::live::test_fs::FaultFs;
        use crate::live::{CommitGuard, LiveTrack, committed_state};
        use crate::state::{Control, tests::show};
        use notele_core::scene::GraphicId;
        let d = std::env::temp_dir().join(format!("notele-r8-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("tok")).unwrap();
        let (p, t) = (d.join("state.json"), d.join("tok/state.commit"));
        let fs = FaultFs::default();
        let guard = Arc::new(CommitGuard::with_fs(
            &p,
            t.clone(),
            true,
            Box::new(fs.clone()),
        ));
        let saver = Mutex::new(StateSaver::with_fs(
            p.clone(),
            Some(guard.clone()),
            Box::new(fs.clone()),
        ));
        let mut control = Control::new(0);
        control.load_show(1, show(), None).unwrap();
        let mut hub = Hub::new(control, None, None, None);
        hub.live = Some(LiveTrack::with_guard(guard));
        let hub = Mutex::new(hub);
        let mut handed = Vec::new();
        for step in 0..3 {
            let mut h = hub.lock().unwrap();
            match step {
                0 => h.control.take(2, Some(GraphicId(1001)), None).unwrap(),
                1 => h.control.take(3, Some(GraphicId(1002)), None).unwrap(),
                _ => h.control.out(4, None, None).unwrap(),
            };
            let h = &mut *h;
            h.live
                .as_mut()
                .unwrap()
                .announce_if_changed(&h.control)
                .unwrap()
                .1
                .unwrap();
            handed.push(h.live_change(5).unwrap());
        }
        assert_eq!(
            handed.iter().map(|(g, _)| *g).collect::<Vec<_>>(),
            [1, 2, 3]
        );
        let alarm = |hub: &Mutex<Hub>| hub.lock().unwrap().control.state_not_saved().is_some();
        persist(&saver, &hub, handed[1].0, &handed[1].1);
        assert!(!alarm(&hub));
        assert!(!t.exists(), "a superseded save wrote a token");
        fs.fail_replace.lock().unwrap().push(p.clone());
        persist(&saver, &hub, handed[2].0, &handed[2].1);
        assert!(alarm(&hub));
        fs.fail_replace.lock().unwrap().clear();
        persist(&saver, &hub, handed[0].0, &handed[0].1);
        assert!(
            alarm(&hub),
            "R8: a skipped older save cleared state_not_saved"
        );
        assert!(!t.exists(), "R8: a token without the newest state saved");
        // The poll's retry (STATE_RETRY): the newest state again.
        let retry = {
            let mut h = hub.lock().unwrap();
            h.live.as_mut().unwrap().forget();
            h.live_change(6).unwrap()
        };
        assert_eq!(retry.0, 4);
        persist(&saver, &hub, retry.0, &retry.1);
        assert!(!alarm(&hub), "the committed retry clears the alarm");
        let saved = committed_state(&p, &t).unwrap().unwrap();
        assert_eq!(
            saved.taken,
            Vec::<u32>::new(),
            "the token vouches for the newest"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The test-only seam in [`persist`]: run after the save, with the
    /// saver's lock released and before the hub's, for the state file
    /// `path`. Keyed by path so other tests' saves never stop in it.
    type PauseHook = Arc<dyn Fn(&std::path::Path, u64) + Send + Sync>;
    static PAUSE: Mutex<Option<PauseHook>> = Mutex::new(None);
    /// The tests that set [`PAUSE`] run one at a time.
    static PAUSE_TESTS: Mutex<()> = Mutex::new(());

    pub(super) fn persist_pause(path: &std::path::Path, generation: u64) {
        let hook = PAUSE.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(h) = hook {
            h(path, generation);
        }
    }

    /// One state file, its token, a fault-injecting file system, a hub on
    /// a show with its track and guard, and a saver, as the server makes
    /// them.
    struct Rig {
        dir: PathBuf,
        p: PathBuf,
        t: PathBuf,
        fs: crate::live::test_fs::FaultFs,
        saver: Arc<Mutex<StateSaver>>,
        hub: Arc<Mutex<Hub>>,
    }

    impl Rig {
        fn new(tag: &str) -> Rig {
            use crate::live::{CommitGuard, LiveTrack};
            use crate::state::{Control, tests::show};
            let dir = std::env::temp_dir().join(format!("notele-srv-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("tok")).unwrap();
            let (p, t) = (dir.join("state.json"), dir.join("tok/state.commit"));
            let fs = crate::live::test_fs::FaultFs::default();
            let guard = Arc::new(CommitGuard::with_fs(
                &p,
                t.clone(),
                true,
                Box::new(fs.clone()),
            ));
            let saver = Arc::new(Mutex::new(StateSaver::with_fs(
                p.clone(),
                Some(guard.clone()),
                Box::new(fs.clone()),
            )));
            let mut control = Control::new(0);
            control.load_show(1, show(), None).unwrap();
            let mut hub = Hub::new(control, None, None, None);
            hub.live = Some(LiveTrack::with_guard(guard));
            Rig {
                dir,
                p,
                t,
                fs,
                saver,
                hub: Arc::new(Mutex::new(hub)),
            }
        }

        /// What a restart on the same show would put on air: `Some(taken)`
        /// when it restores.
        fn restart(&self) -> Option<Vec<u32>> {
            use crate::live::{Restore, restore};
            let mut c = crate::state::Control::new(0);
            c.load_show(1, crate::state::tests::show(), None).unwrap();
            match restore(&mut c, &self.p, &self.t, 9) {
                Restore::Restored(_) => Some(c.taken().iter().map(|g| g.0).collect()),
                _ => None,
            }
        }

        /// One request through the hub (`begin`, then `finish` with the
        /// core's reply when it has a core step), then `persist` of what it
        /// handed out, as `handle_connection` does.
        fn request(&self, path: &str, core: Result<(), crate::vcore::VcoreError>, now: u64) {
            let req = Request {
                method: "POST".into(),
                path: format!("/api/v1{path}"),
                query: vec![],
                headers: vec![],
                body: b"{}".to_vec(),
            };
            let save = {
                let mut h = self.hub.lock().unwrap();
                let step = h.begin(&req, path, now);
                let mut save = h.live_change(now);
                if let crate::api::Step::Core { pending, ticket } = step {
                    drop(ticket);
                    let reply = core.map(|()| notele_ipc::vcore::Reply::new(1, 0));
                    let _ = h.finish(pending, reply, now);
                    if let Some(s) = h.live_change(now) {
                        save = Some(s);
                    }
                }
                save
            };
            if let Some((g, s)) = save {
                persist(&self.saver, &self.hub, g, &s);
            }
        }

        /// What the hub hands out now, persisted (a change made directly on
        /// the control, as a request would).
        fn save(&self, now: u64) {
            let save = self.hub.lock().unwrap().live_change(now);
            if let Some((g, s)) = save {
                persist(&self.saver, &self.hub, g, &s);
            }
        }

        /// The poll loop's retry, if due: what it hands out, persisted.
        fn retry(&self, now: u64) -> bool {
            let save = {
                let mut h = self.hub.lock().unwrap();
                if !h.state_retry_due() {
                    return false;
                }
                if let Some(t) = h.live.as_mut() {
                    t.forget();
                }
                h.live_change(now)
            };
            if let Some((g, s)) = save {
                persist(&self.saver, &self.hub, g, &s);
            }
            true
        }

        fn alarms(&self) -> (bool, bool) {
            let h = self.hub.lock().unwrap();
            (
                h.control.state_not_saved().is_some(),
                h.control.state_token_not_cleared().is_some(),
            )
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// N1 (review r6): generation 1 (a TAKE) is committed but its persist
    /// pauses before the hub lock; generation 2 (an OUT) fails and reports;
    /// then 1's success is applied. It must not clear 2's alarms, the retry
    /// must stay due, and once the fault is gone the retry commits the OUT.
    /// `fault`: "save" (the state write fails), "unlink" (the unlink before
    /// the OUT and the state write fail), "token" (the token write fails).
    fn older_commit_after_newer_failure(fault: &str) {
        use notele_core::scene::GraphicId;
        use std::sync::Condvar;
        let _one = PAUSE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let rig = Rig::new(&format!("n1-{fault}"));
        let first = {
            let mut h = rig.hub.lock().unwrap();
            h.control.take(2, Some(GraphicId(1001)), None).unwrap();
            h.live_change(2).unwrap()
        };
        assert_eq!(first.0, 1);
        let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
        {
            let (gate, p) = (gate.clone(), rig.p.clone());
            *PAUSE.lock().unwrap() = Some(Arc::new(move |path: &std::path::Path, g: u64| {
                if path != p || g != 1 {
                    return;
                }
                let (m, cv) = &*gate;
                let mut st = m.lock().unwrap();
                st.0 = true;
                cv.notify_all();
                while !st.1 {
                    st = cv.wait(st).unwrap();
                }
            }));
        }
        let paused = {
            let (s, h, f) = (rig.saver.clone(), rig.hub.clone(), first.clone());
            std::thread::spawn(move || persist(&s, &h, f.0, &f.1))
        };
        {
            let (m, cv) = &*gate;
            let mut st = m.lock().unwrap();
            while !st.0 {
                st = cv.wait(st).unwrap();
            }
        }
        // Generation 1 is committed on disk, not yet reported.
        assert_eq!(rig.restart(), Some(vec![1001]));
        match fault {
            "unlink" => {
                rig.fs.fail_remove.lock().unwrap().push(rig.t.clone());
                rig.fs.fail_replace.lock().unwrap().push(rig.p.clone());
            }
            "token" => rig.fs.fail_replace.lock().unwrap().push(rig.t.clone()),
            _ => rig.fs.fail_replace.lock().unwrap().push(rig.p.clone()),
        }
        rig.request("/graphics/1001/out", Ok(()), 3);
        assert_eq!(
            rig.alarms(),
            (true, fault == "unlink"),
            "{fault}: generation 2's failure reported"
        );
        {
            let (m, cv) = &*gate;
            m.lock().unwrap().1 = true;
            cv.notify_all();
        }
        paused.join().unwrap();
        *PAUSE.lock().unwrap() = None;
        // The late success of generation 1 is applied now.
        assert_eq!(
            rig.alarms(),
            (true, fault == "unlink"),
            "N1 ({fault}): an older Committed cleared the newer alarms"
        );
        assert!(
            rig.hub.lock().unwrap().state_retry_due(),
            "N1 ({fault}): no retry is due"
        );
        if fault == "unlink" {
            // The allowed case (an OUT is never refused): the old TAKE is
            // restorable while the red alarm says so.
            assert_eq!(rig.restart(), Some(vec![1001]));
        } else {
            assert_eq!(rig.restart(), None, "N1 ({fault}): the old TAKE restorable");
        }
        // Still failing: the retry runs, nothing changes.
        assert!(rig.retry(4));
        assert!(rig.alarms().0);
        // The fault is gone: the next retry commits the OUT.
        rig.fs.fail_replace.lock().unwrap().clear();
        rig.fs.fail_remove.lock().unwrap().clear();
        assert!(rig.retry(5));
        assert_eq!(
            rig.alarms(),
            (false, false),
            "N1 ({fault}): the committed retry clears both alarms"
        );
        assert!(!rig.hub.lock().unwrap().state_retry_due());
        assert_eq!(
            rig.restart(),
            Some(vec![]),
            "N1 ({fault}): the newest committed state is the OUT"
        );
    }

    #[test]
    fn an_older_commit_never_clears_a_newer_save_failure() {
        older_commit_after_newer_failure("save");
    }

    #[test]
    fn an_older_commit_never_clears_a_newer_unlink_failure() {
        older_commit_after_newer_failure("unlink");
    }

    #[test]
    fn an_older_commit_never_clears_a_newer_token_write_failure() {
        older_commit_after_newer_failure("token");
    }

    /// Round 7 (the first-use workstation's clean-restore round 2): while
    /// a request's save is in flight (saved, its outcome not yet reported)
    /// the poll loop's retry is not due, so it cannot announce over it and
    /// leave the request's reply without a commit token. Once the commit is
    /// reported nothing is due; a failed save makes the retry due.
    #[test]
    fn no_retry_is_due_while_a_save_is_in_flight() {
        use notele_core::scene::GraphicId;
        use std::sync::Condvar;
        let _one = PAUSE_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        let rig = Rig::new("in-flight");
        let handed = {
            let mut h = rig.hub.lock().unwrap();
            h.control.take(2, Some(GraphicId(1001)), None).unwrap();
            h.live_change(2).unwrap()
        };
        assert!(
            !rig.hub.lock().unwrap().state_retry_due(),
            "handed out, not yet saved: no retry"
        );
        let gate = Arc::new((Mutex::new((false, false)), Condvar::new()));
        {
            let (gate, p) = (gate.clone(), rig.p.clone());
            *PAUSE.lock().unwrap() = Some(Arc::new(move |path: &std::path::Path, _g: u64| {
                if path != p {
                    return;
                }
                let (m, cv) = &*gate;
                let mut st = m.lock().unwrap();
                st.0 = true;
                cv.notify_all();
                while !st.1 {
                    st = cv.wait(st).unwrap();
                }
            }));
        }
        let saving = {
            let (s, h, g) = (rig.saver.clone(), rig.hub.clone(), handed.clone());
            std::thread::spawn(move || persist(&s, &h, g.0, &g.1))
        };
        {
            let (m, cv) = &*gate;
            let mut st = m.lock().unwrap();
            while !st.0 {
                st = cv.wait(st).unwrap();
            }
        }
        // Saved and committed on disk, its outcome not reported yet.
        assert_eq!(rig.restart(), Some(vec![1001]));
        assert!(
            !rig.hub.lock().unwrap().state_retry_due(),
            "a retry was due while the request's save was in flight"
        );
        {
            let (m, cv) = &*gate;
            m.lock().unwrap().1 = true;
            cv.notify_all();
        }
        saving.join().unwrap();
        *PAUSE.lock().unwrap() = None;
        assert!(
            !rig.hub.lock().unwrap().state_retry_due(),
            "committed: nothing due"
        );
        assert_eq!(
            rig.restart(),
            Some(vec![1001]),
            "the request's own commit stands"
        );
        rig.fs.fail_replace.lock().unwrap().push(rig.p.clone());
        rig.request("/graphics/1001/out", Ok(()), 3);
        assert!(
            rig.hub.lock().unwrap().state_retry_due(),
            "a failed save makes the retry due"
        );
    }

    /// The other direction: a failure that finishes after a newer commit
    /// never raises the alarm again.
    #[test]
    fn a_late_failure_never_overwrites_a_newer_commit() {
        let mut c = crate::state::Control::new(0);
        c.note_committed(1, 5);
        c.note_save_failed(2, 4, "late".into());
        c.note_unlink(2, 5, Err("late".into()));
        assert!(c.state_not_saved().is_none() && c.state_token_not_cleared().is_none());
        c.note_save_failed(3, 6, "newer".into());
        c.note_committed(4, 5);
        assert!(
            c.state_not_saved().is_some(),
            "a commit of 5 cleared the failure of 6"
        );
        c.note_committed(5, 6);
        assert!(c.state_not_saved().is_none());
        c.note_unlink(6, 7, Err("stuck".into()));
        c.note_unlink(7, 6, Ok(()));
        assert!(
            c.state_token_not_cleared().is_some(),
            "an older unlink cleared a newer failure"
        );
        c.note_unlink(8, 8, Ok(()));
        assert!(c.state_token_not_cleared().is_none());
    }

    /// N5 (review r6): a TAKE committed; CLEAN's unlink fails and its save
    /// does not happen (the state write fails too), so the old TAKE's token
    /// stays (red alarm); the file system recovers; a repeated CLEAN,
    /// though nothing changes, unlinks before it reaches the render and the
    /// core, clears the alarm, and is saved and committed.
    #[test]
    fn a_repeated_clean_unlinks_again_after_a_failed_unlink() {
        use notele_core::scene::GraphicId;
        let rig = Rig::new("n5-unlink");
        rig.hub
            .lock()
            .unwrap()
            .control
            .take(2, Some(GraphicId(1001)), None)
            .unwrap();
        rig.save(2);
        assert_eq!(rig.restart(), Some(vec![1001]));
        rig.fs.fail_remove.lock().unwrap().push(rig.t.clone());
        rig.fs.fail_replace.lock().unwrap().push(rig.p.clone());
        rig.request("/output/clean", Ok(()), 3);
        assert_eq!(
            rig.alarms(),
            (true, true),
            "the failed unlink raises the red alarm"
        );
        assert_eq!(
            rig.restart(),
            Some(vec![1001]),
            "the allowed case: the stale token stays"
        );
        rig.fs.fail_remove.lock().unwrap().clear();
        rig.fs.fail_replace.lock().unwrap().clear();
        let seen: Arc<Mutex<Vec<String>>> = Arc::default();
        {
            let (seen, t) = (seen.clone(), rig.t.clone());
            *rig.fs.after.lock().unwrap() = Some(Box::new(move |op, path| {
                if path == t {
                    seen.lock().unwrap().push(op.to_owned());
                }
            }));
        }
        rig.request("/output/clean", Ok(()), 4);
        let ops = seen.lock().unwrap().clone();
        assert_eq!(
            ops.first().map(String::as_str),
            Some("remove"),
            "N5: the repeated CLEAN did not unlink first: {ops:?}"
        );
        assert_eq!(rig.alarms(), (false, false));
        assert_eq!(
            rig.restart(),
            Some(vec![]),
            "the repeated CLEAN is committed"
        );
        assert!(!rig.hub.lock().unwrap().state_retry_due());
    }

    /// N5: CLEAN whose MIX_DISABLE fails, then CLEAN again: each unlinks
    /// before reaching the core, the old TAKE is never restorable, and the
    /// second is committed.
    #[test]
    fn a_repeated_clean_after_a_failed_mix_disable_is_committed() {
        use notele_core::scene::GraphicId;
        let rig = Rig::new("n5-core");
        rig.hub
            .lock()
            .unwrap()
            .control
            .take(2, Some(GraphicId(1001)), None)
            .unwrap();
        rig.save(2);
        rig.request("/output/clean", Err(crate::vcore::VcoreError::Timeout), 3);
        assert_eq!(
            rig.restart(),
            Some(vec![]),
            "CLEAN is committed whether the core confirmed it or not"
        );
        let removes: Arc<Mutex<u32>> = Arc::default();
        {
            let (removes, t) = (removes.clone(), rig.t.clone());
            *rig.fs.after.lock().unwrap() = Some(Box::new(move |op, path| {
                if path == t && op == "remove" {
                    *removes.lock().unwrap() += 1;
                }
            }));
        }
        rig.request("/output/clean", Ok(()), 4);
        assert!(
            *removes.lock().unwrap() >= 1,
            "N5: the repeated CLEAN never unlinked"
        );
        assert_eq!(rig.restart(), Some(vec![]));
        assert_eq!(rig.alarms(), (false, false));
    }

    #[test]
    fn token_comparison() {
        assert!(token_ok("abcdefgh", "abcdefgh"));
        assert!(!token_ok("abcdefgi", "abcdefgh"));
        assert!(!token_ok("abcdefg", "abcdefgh"));
        assert!(!token_ok("", "abcdefgh"));
        assert!(!token_ok("abcdefghabcdefgh", "abcdefgh"));
        let r = |h: Option<&str>| Request {
            method: "GET".into(),
            path: "/".into(),
            query: vec![],
            headers: h
                .map(|v| vec![("authorization".to_owned(), v.to_owned())])
                .unwrap_or_default(),
            body: vec![],
        };
        assert!(authorised(&r(None), None));
        assert!(!authorised(&r(None), Some("secret12")));
        assert!(authorised(&r(Some("Bearer secret12")), Some("secret12")));
        assert!(authorised(&r(Some("bearer secret12")), Some("secret12")));
        assert!(!authorised(&r(Some("Basic secret12")), Some("secret12")));
        assert!(!authorised(&r(Some("Bearer wrong123")), Some("secret12")));
    }

    #[test]
    fn origin_gate_and_cors_headers() {
        let r = |origin: Option<&str>| Request {
            method: "POST".into(),
            path: "/api/v1/take".into(),
            query: vec![],
            headers: origin
                .map(|v| vec![("origin".to_owned(), v.to_owned())])
                .unwrap_or_default(),
            body: vec![],
        };
        let allowed = vec!["http://localhost:8000".to_owned()];
        // Companion and curl send no Origin: unaffected, whatever the list.
        assert_eq!(origin_check(&r(None), &[]), OriginCheck::Absent);
        assert_eq!(origin_check(&r(None), &allowed), OriginCheck::Absent);
        // A browser page: refused unless listed; the match ignores ASCII case.
        assert_eq!(
            origin_check(&r(Some("http://evil.example")), &[]),
            OriginCheck::Forbidden("http://evil.example".into())
        );
        assert_eq!(
            origin_check(&r(Some("http://evil.example")), &allowed),
            OriginCheck::Forbidden("http://evil.example".into())
        );
        assert_eq!(
            origin_check(&r(Some("null")), &allowed),
            OriginCheck::Forbidden("null".into())
        );
        assert_eq!(
            origin_check(&r(Some("http://localhost:8000")), &allowed),
            OriginCheck::Allowed("http://localhost:8000".into())
        );
        assert_eq!(
            origin_check(&r(Some("HTTP://LocalHost:8000")), &allowed),
            OriginCheck::Allowed("HTTP://LocalHost:8000".into())
        );
        // A different port is a different origin.
        assert!(matches!(
            origin_check(&r(Some("http://localhost:8001")), &allowed),
            OriginCheck::Forbidden(_)
        ));
        // Two Origin headers (no browser sends that) are refused whichever
        // comes first, even when one is listed.
        let mut two = r(Some("http://localhost:8000"));
        two.headers
            .push(("Origin".to_owned(), "http://evil.example".to_owned()));
        assert!(matches!(
            origin_check(&two, &allowed),
            OriginCheck::Forbidden(_)
        ));
        two.headers.reverse();
        assert!(matches!(
            origin_check(&two, &allowed),
            OriginCheck::Forbidden(_)
        ));
        // Headers: none without an origin, never `*`; echoed for an allowed
        // one; the preflight extras only on OPTIONS.
        let plain = with_cors(Response::json(200, &serde_json::json!({})), None, false);
        assert!(
            plain
                .headers
                .iter()
                .all(|(k, _)| !k.eq_ignore_ascii_case("access-control-allow-origin"))
        );
        let cors = with_cors(
            Response::json(200, &serde_json::json!({})),
            Some("http://localhost:8000"),
            false,
        );
        let find = |resp: &Response, name: &str| {
            resp.headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.clone())
        };
        assert_eq!(
            find(&cors, "access-control-allow-origin").as_deref(),
            Some("http://localhost:8000")
        );
        assert_eq!(find(&cors, "vary").as_deref(), Some("Origin"));
        assert!(find(&cors, "access-control-allow-methods").is_none());
        let pre = with_cors(
            Response::new(204, "text/plain", Vec::new()),
            Some("http://localhost:8000"),
            true,
        );
        assert_eq!(
            find(&pre, "access-control-allow-headers").as_deref(),
            Some("Authorization, Content-Type")
        );
    }
}
