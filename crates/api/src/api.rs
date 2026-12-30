//! Request routing: each API path to its state operation. [`ROUTES`] is the
//! one list of what the API offers; the OpenAPI document is built from it
//! (`crate::openapi`) and [`Hub::handle`] dispatches by it.
//!
//! The [`Hub`] owns the state and the two local links (video core socket,
//! render link). It is shared behind one mutex by the connection threads and
//! the background poller (`crate::server`); a request holds the lock for its
//! own state work only. A video-core round trip (bounded by
//! `vcore::REQUEST_TIMEOUT`) never runs under the hub lock: [`Hub::begin`]
//! does the state step and hands back a [`Step::Core`], the server runs the
//! command outside the lock in request order ([`CoreTurns`]), and
//! [`Hub::finish`] builds the reply. So a stalled core delays the request
//! that needs it and the core commands queued behind it, never a
//! `GET /health` or the render's all-out scene on CLEAN.

use notele_ipc::rtmon::RtReport;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, mpsc};

use notele_ipc::vcore::Reply;
use serde_json::{Value, json};

use crate::config::is_show_name;
use crate::http::{Request, Response};
use crate::render_link::RenderLink;
use crate::show::{ShowErrors, ShowFile, load_show};
use crate::state::{Control, Refusal};
use crate::vcore::{VcoreClient, VcoreError};

/// One API route.
#[derive(Clone, Copy, Debug)]
pub struct Route {
    pub id: &'static str,
    pub method: &'static str,
    /// Path under `/api/v1`, with `{param}` segments.
    pub path: &'static str,
    pub summary: &'static str,
    pub description: &'static str,
    pub mutating: bool,
    /// Schema name of the 200 body.
    pub ok_schema: &'static str,
    /// Schema name of the request body for mutations; `MutationRequest` if
    /// `None`.
    pub body_schema: Option<&'static str>,
}

impl Route {
    pub fn path_params(&self) -> Vec<&'static str> {
        self.path
            .split('/')
            .filter_map(|s| s.strip_prefix('{').and_then(|s| s.strip_suffix('}')))
            .collect()
    }

    pub fn ok_response(&self) -> Value {
        if self.ok_schema == "Metrics" {
            return json!({ "description": "OK", "content": { "text/plain": { "schema": { "type": "string" } } } });
        }
        json!({ "description": "OK", "content": { "application/json": { "schema": { "$ref": format!("#/components/schemas/{}", self.ok_schema) } } } })
    }

    /// Matches a concrete path, returning the parameters in order.
    fn matches(&self, method: &str, path: &str) -> Option<Vec<String>> {
        if method != self.method {
            return None;
        }
        let mut params = Vec::new();
        let mut want = self.path.split('/');
        let mut have = path.split('/');
        loop {
            match (want.next(), have.next()) {
                (None, None) => return Some(params),
                (Some(w), Some(h)) if w.starts_with('{') => {
                    if h.is_empty() {
                        return None;
                    }
                    params.push(h.to_owned());
                }
                (Some(w), Some(h)) if w == h => {}
                _ => return None,
            }
        }
    }
}

macro_rules! route {
    ($id:literal, $m:literal, $p:literal, $s:literal, $d:literal, get, $ok:literal) => {
        Route {
            id: $id,
            method: $m,
            path: $p,
            summary: $s,
            description: $d,
            mutating: false,
            ok_schema: $ok,
            body_schema: None,
        }
    };
    ($id:literal, $m:literal, $p:literal, $s:literal, $d:literal, mutate) => {
        Route {
            id: $id,
            method: $m,
            path: $p,
            summary: $s,
            description: $d,
            mutating: true,
            ok_schema: "Mutation",
            body_schema: None,
        }
    };
    ($id:literal, $m:literal, $p:literal, $s:literal, $d:literal, mutate, $body:literal) => {
        Route {
            id: $id,
            method: $m,
            path: $p,
            summary: $s,
            description: $d,
            mutating: true,
            ok_schema: "Mutation",
            body_schema: Some($body),
        }
    };
}

/// Every route of the M5-10 subset (SPEC §14; UI.md §8 for `/take`, `/out`,
/// `/graphics/{id}/toggle`, `/alarms/ack`, `/state`).
pub const ROUTES: &[Route] = &[
    route!(
        "getHealth",
        "GET",
        "/health",
        "Process health",
        "State, revision, alarm counts and link status in one small object. Also served at `/health` without the prefix.",
        get,
        "Health"
    ),
    route!(
        "getMetrics",
        "GET",
        "/metrics",
        "Metrics",
        "Prometheus text exposition of the control state and the video core's counters.",
        get,
        "Metrics"
    ),
    route!(
        "getState",
        "GET",
        "/state",
        "Whole state",
        "Everything the operator app and the panel show, as the `state` event carries it.",
        get,
        "State"
    ),
    route!(
        "getOpenapi",
        "GET",
        "/openapi.json",
        "This document",
        "OpenAPI 3.1.",
        get,
        "Document"
    ),
    route!(
        "listShows",
        "GET",
        "/shows",
        "List show files",
        "Show files under shows.dir with whether each parses; `current` is the loaded one.",
        get,
        "ShowList"
    ),
    route!(
        "getShow",
        "GET",
        "/show",
        "The loaded show",
        "Null when none is loaded.",
        get,
        "Show"
    ),
    route!(
        "loadShow",
        "POST",
        "/shows/{name}/load",
        "Load a show",
        "Reads `<shows.dir>/<name>.toml`, its sport file and preset, its graphics files and every image (SHA-256 and PNG header checked). Any problem refuses the whole show with 422 `show_refused` and `where` = file:line:col; the previous show stays loaded. On success every graphic is out; the output mode is kept.",
        mutate
    ),
    route!(
        "listGraphics",
        "GET",
        "/graphics",
        "Graphics of the show",
        "Each with taken, on_air, tally and the render's gate.",
        get,
        "Channels"
    ),
    route!(
        "getGraphic",
        "GET",
        "/graphics/{id}",
        "One graphic",
        "By id or name.",
        get,
        "Graphic"
    ),
    route!(
        "takeGraphic",
        "POST",
        "/graphics/{id}/take",
        "Take one graphic",
        "Fades in over its take_fade_frames once the gate allows. 409 `clean_on` while the output is clean.",
        mutate
    ),
    route!(
        "outGraphic",
        "POST",
        "/graphics/{id}/out",
        "Take one graphic out",
        "Fades out. Always allowed.",
        mutate
    ),
    route!(
        "toggleGraphic",
        "POST",
        "/graphics/{id}/toggle",
        "Toggle one graphic",
        "Take if out, out if taken (panel keys 24, 30, 31).",
        mutate
    ),
    route!(
        "takeAll",
        "POST",
        "/take",
        "TAKE: every graphic of the show",
        "Panel key 8. 409 `clean_on` while the output is clean.",
        mutate
    ),
    route!(
        "outAll",
        "POST",
        "/out",
        "OUT: every graphic out",
        "Panel key 16.",
        mutate
    ),
    route!(
        "getOutput",
        "GET",
        "/output",
        "Output mode",
        "normal or clean, with the mix state the video core reports.",
        get,
        "Output"
    ),
    route!(
        "cleanOutput",
        "POST",
        "/output/clean",
        "EMERGENCY CLEAN",
        "Panel key 32, F12. Sends MIX_DISABLE to the video core over its control socket (works with the render down), takes every graphic out and sets the mode to clean. Never refused: if the video core is unreachable the state still changes and `video_core` carries the error (503 is NOT returned; check the alarm). Ignores if_revision.",
        mutate
    ),
    route!(
        "normalOutput",
        "POST",
        "/output/normal",
        "Back to normal",
        "Panel key 31 (1 s hold), Shift+F12. Sends MIX_ENABLE; graphics stay out until TAKE. 503 `video_core_unavailable` if the core did not confirm (the mode stays clean). 409 `superseded_by_clean` if a CLEAN came in before the core confirmed (the later press wins: the mode stays clean and the mix ends disabled).",
        mutate
    ),
    route!(
        "listChannels",
        "GET",
        "/channels",
        "Channels",
        "One channel in this release.",
        get,
        "Channels"
    ),
    route!(
        "getChannel",
        "GET",
        "/channels/{ch}",
        "Channel status",
        "Video core status and counters, render link, gate thresholds, graphics with gates.",
        get,
        "Channel"
    ),
    route!(
        "listSources",
        "GET",
        "/channels/{ch}/sources",
        "NDI sources",
        "Asks the video core (LIST_SOURCES). `available: false` with a message when the core has no NDI input yet or is unreachable.",
        get,
        "Sources"
    ),
    route!(
        "selectSource",
        "PUT",
        "/channels/{ch}/source",
        "Select the NDI source",
        "Asks the video core (SELECT_SOURCE). 503 `not_available` when the core has no NDI input, 503 `video_core_unavailable` when unreachable.",
        mutate,
        "SelectSourceRequest"
    ),
    route!(
        "getAlarms",
        "GET",
        "/alarms",
        "Alarms",
        "Current alarms with severity and whether the operator has seen them.",
        get,
        "Alarms"
    ),
    route!(
        "ackAlarms",
        "POST",
        "/alarms/ack",
        "SEEN: acknowledge alarms",
        "Panel key 24. Marks every current alarm seen; one that clears and returns is unseen again.",
        mutate
    ),
    route!(
        "listEvents",
        "GET",
        "/events",
        "Event log, or the event socket",
        "Without Upgrade: the last 256 log lines (`since` filters by seq). With `Upgrade: websocket`: the event socket (see x-events).",
        get,
        "EventList"
    ),
];

/// How a request turned out, for the server's log line and event push.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// The scene changed: publish to the render and push `state`.
    pub scene_changed: bool,
}

/// A video-core command a request still needs after its state step; the
/// server runs it outside the hub lock and hands the result to
/// [`Hub::finish`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pending {
    /// CLEAN: the state is already clean and published; `changed` is for
    /// the reply.
    MixDisable {
        changed: bool,
    },
    /// NORMAL: the mode flips only once the core confirms, and only if no
    /// CLEAN came in meanwhile: `cleans` is [`Control::cleans`] at begin
    /// (D-040 d).
    MixEnable {
        cleans: u64,
    },
    ListSources,
    SelectSource(String),
}

/// What [`Hub::begin`] produced.
#[derive(Debug)]
pub enum Step {
    Done(Response, Outcome),
    /// Run `pending` at the core in turn `ticket` (outside the hub lock),
    /// then call [`Hub::finish`].
    Core {
        pending: Pending,
        ticket: Ticket,
    },
}

impl From<(Response, Outcome)> for Step {
    fn from((r, o): (Response, Outcome)) -> Step {
        Step::Done(r, o)
    }
}

/// FIFO turns for the video-core commands requests issue. A ticket is
/// drawn under the hub lock (so turns follow request order: a CLEAN then a
/// NORMAL reach the core in that order whatever the threads do) and served
/// outside it. The poller's status round trips take no ticket; they share
/// only the client lock.
#[derive(Debug, Default)]
pub struct CoreTurns {
    queue: Mutex<Queue>,
    served: Condvar,
}

#[derive(Debug, Default)]
struct Queue {
    /// The next ticket to hand out.
    next: u64,
    /// The ticket being served.
    serving: u64,
    /// Tickets dropped before their turn came; skipped when reached.
    abandoned: BTreeSet<u64>,
}

impl Queue {
    fn advance(&mut self) {
        self.serving += 1;
        while self.abandoned.remove(&self.serving) {
            self.serving += 1;
        }
    }
}

impl CoreTurns {
    fn lock(&self) -> std::sync::MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Draws the next ticket; call under the hub lock.
    pub fn draw(turns: &Arc<CoreTurns>) -> Ticket {
        let mut q = turns.lock();
        let n = q.next;
        q.next += 1;
        Ticket {
            turns: turns.clone(),
            n,
            live: true,
        }
    }

    fn done(&self) {
        let mut q = self.lock();
        q.advance();
        self.served.notify_all();
    }

    fn abandon(&self, n: u64) {
        let mut q = self.lock();
        if q.serving == n {
            q.advance();
            self.served.notify_all();
        } else if n > q.serving {
            q.abandoned.insert(n);
        }
    }
}

/// A place in the core queue. Dropped without [`Turn::take`] (a panic
/// between drawing it and taking the turn, or a caller that gives up), it
/// is skipped, so a lost ticket never jams the queue.
pub struct Ticket {
    turns: Arc<CoreTurns>,
    n: u64,
    live: bool,
}

impl Ticket {
    pub fn number(&self) -> u64 {
        self.n
    }
}

impl std::fmt::Debug for Ticket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Ticket({})", self.n)
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        if self.live {
            self.turns.abandon(self.n);
        }
    }
}

/// The right to talk to the core; the next ticket is served when it drops
/// (also on a panic, so a lost turn never jams the queue).
pub struct Turn {
    turns: Arc<CoreTurns>,
}

impl Turn {
    /// Waits until `ticket` is up.
    pub fn take(mut ticket: Ticket) -> Turn {
        let turns = ticket.turns.clone();
        let mut q = turns.lock();
        while q.serving != ticket.n {
            q = turns.served.wait(q).unwrap_or_else(|e| e.into_inner());
        }
        ticket.live = false;
        drop(q);
        Turn { turns }
    }
}

impl Drop for Turn {
    fn drop(&mut self) {
        self.turns.done();
    }
}

/// Runs one pending command at the core. Call outside the hub lock, holding
/// the [`Turn`] for its ticket.
pub fn run_core(
    vcore: Option<&Arc<Mutex<VcoreClient>>>,
    pending: &Pending,
) -> Result<Reply, VcoreError> {
    let Some(vc) = vcore else {
        return Err(VcoreError::Connect(
            "no video_core.socket is configured".to_owned(),
        ));
    };
    let mut vc = vc
        .lock()
        .map_err(|_| VcoreError::Io("video core client lock poisoned".to_owned()))?;
    match pending {
        Pending::MixDisable { .. } => vc.mix_disable(),
        Pending::MixEnable { .. } => vc.mix_enable(),
        Pending::ListSources => vc.list_sources(),
        Pending::SelectSource(name) => vc.select_source(name),
    }
}

/// The control process's shared core.
///
/// The video-core client sits behind its own lock so the background status
/// poll (`crate::server`) can make its round trip without holding the hub,
/// and so can the requests ([`Step::Core`]). Lock order: hub, then vcore;
/// nothing holds vcore while taking the hub.
pub struct Hub {
    pub control: Control,
    pub vcore: Option<Arc<Mutex<VcoreClient>>>,
    pub render: Option<RenderLink>,
    pub shows_dir: Option<PathBuf>,
    /// Turn order for the requests' core commands.
    pub turns: Arc<CoreTurns>,
    /// Event socket subscribers.
    pub subscribers: Vec<mpsc::Sender<String>>,
    /// The live take state's change tracker when it is saved (`[state]
    /// file`, D-068 i).
    pub live: Option<crate::live::LiveTrack>,
    /// Last published views, to push only on change.
    last_state: Option<Value>,
    last_alarms: Option<Value>,
    last_event_seq: u64,
}

impl Hub {
    pub fn new(
        control: Control,
        vcore: Option<VcoreClient>,
        render: Option<RenderLink>,
        shows_dir: Option<PathBuf>,
    ) -> Hub {
        Hub {
            control,
            vcore: vcore.map(|v| Arc::new(Mutex::new(v))),
            render,
            shows_dir,
            turns: Arc::new(CoreTurns::default()),
            subscribers: Vec::new(),
            live: None,
            last_state: None,
            last_alarms: None,
            last_event_seq: 0,
        }
    }

    /// The live state to save if it changed or a change was announced
    /// since the last call, with its generation (D-068 i). Call under the
    /// hub lock after a request or a poll; write it after releasing the
    /// lock ([`crate::live::StateSaver`]).
    pub fn live_change(&mut self, now_ms: u64) -> Option<(u64, crate::live::LiveState)> {
        let track = self.live.as_mut()?;
        if let Some((g, r)) = track.announce_if_changed(&self.control) {
            // A change that was not announced before it was published (no
            // path should make one): the token goes now.
            self.control.note_unlink(now_ms, g, r);
        }
        self.live.as_mut()?.change(&self.control)
    }

    /// Whether the poll loop should hand the current state out again: the
    /// newest announced generation is not committed (review r6 N1: retries
    /// follow the newest uncommitted generation, not the alarms), and no
    /// save is in flight, i.e. the newest generation handed out has had its
    /// outcome reported (round 7: a retry that announced over a request's
    /// save in flight superseded it, so the request's reply went out before
    /// any token vouched for its state).
    pub fn state_retry_due(&self) -> bool {
        self.live.as_ref().is_some_and(|t| {
            t.generation() > self.control.state_committed().unwrap_or(0)
                && self.control.state_reported().unwrap_or(0) >= t.handed()
        })
    }

    /// Before a change of what is taken or the output mode is published
    /// (the render, the core, the event subscribers): a new generation and
    /// the commit token unlinked (review r5), if the state changed. A
    /// failed unlink raises `state_token_not_cleared` for that generation;
    /// the change goes on.
    fn announce(&mut self, now_ms: u64) {
        let Some(track) = self.live.as_mut() else {
            return;
        };
        if let Some((g, r)) = track.announce_if_changed(&self.control) {
            self.control.note_unlink(now_ms, g, r);
        }
    }

    /// An output-changing core operation (CLEAN's MIX_DISABLE, NORMAL's
    /// MIX_ENABLE) is about to take its core turn: announced (forced) and
    /// counted in flight, so no commit can vouch for a state the core may
    /// still change (review r6 N4, N5). [`Hub::finish`] ends it.
    pub fn output_op_started(&mut self, now_ms: u64) {
        if let Some(track) = self.live.as_mut() {
            let (g, r) = track.announce_with(1);
            self.control.note_unlink(now_ms, g, r);
        }
    }

    /// The operation's completion (success or failure): announced again
    /// and no longer in flight, in one critical section of the guard, so
    /// the state that results is handed out and committed.
    fn output_op_ended(&mut self, now_ms: u64) {
        if let Some(track) = self.live.as_mut() {
            let (g, r) = track.announce_with(-1);
            self.control.note_unlink(now_ms, g, r);
        }
    }

    /// Records the video core's RT report (`None` = unknown; D-075). When
    /// a required report is incomplete every taken graphic is taken out;
    /// that is announced and published like an OUT.
    pub fn note_core_rt(&mut self, now_ms: u64, report: Option<RtReport>) {
        if self.control.note_core_rt(now_ms, report) {
            self.announce(now_ms);
            self.publish_scene();
        }
    }

    /// The core's RT report is unknown after a failed request
    /// ([`Control::note_core_rt_error`]).
    pub fn note_core_rt_error(&mut self, now_ms: u64, e: &crate::vcore::VcoreError) {
        if self.control.note_core_rt_error(now_ms, e) {
            self.announce(now_ms);
            self.publish_scene();
        }
    }

    /// Records the render's RT report, as [`Hub::note_core_rt`].
    pub fn note_render_rt(&mut self, now_ms: u64, report: Option<RtReport>) {
        if self.control.note_render_rt(now_ms, report) {
            self.announce(now_ms);
            self.publish_scene();
        }
    }

    /// Sends the current scene to the render(s); called after any change.
    pub fn publish_scene(&mut self) {
        if let Some(link) = &mut self.render {
            let snap = self.control.snapshot();
            let th = self.control.thresholds();
            link.publish(&snap, &th);
        }
    }

    /// Pushes what changed to the event socket subscribers; call after any
    /// request and after every background poll.
    pub fn push_events(&mut self, now_ms: u64) {
        self.control.forget_cleared(now_ms);
        let mut msgs: Vec<String> = Vec::new();
        let state = self.control.state_json(now_ms);
        let mut comparable = state.clone();
        if let Some(o) = comparable.as_object_mut() {
            o.remove("uptime_ms");
            // Ages change every tick; compare without them.
            if let Some(ch) = o.get_mut("channel").and_then(|c| c.as_object_mut()) {
                for k in ["video_core", "render"] {
                    if let Some(x) = ch.get_mut(k).and_then(|x| x.as_object_mut()) {
                        x.remove("age_ms");
                        x.remove("counters");
                        x.remove("last_frame_plus_1");
                        // Frame counters and the rate move every report;
                        // the `render_degraded` alarm carries the change.
                        x.remove("frames");
                        x.remove("missed_pct");
                    }
                }
                // GPU readings that move every sample; the clock, the
                // performance state, `slow` and `take_ready` stay compared.
                if let Some(x) = ch.get_mut("gpu").and_then(|x| x.as_object_mut()) {
                    for k in ["age_ms", "power_w", "util_pct", "gr_clock_mhz", "held_ms"] {
                        x.remove(k);
                    }
                }
            }
        }
        if self.last_state.as_ref() != Some(&comparable) {
            msgs.push(
                json!({ "type": "state", "revision": self.control.revision(), "state": state })
                    .to_string(),
            );
            self.last_state = Some(comparable);
        }
        let alarms = self.control.alarms_json(now_ms);
        if self.last_alarms.as_ref() != Some(&alarms) {
            msgs.push(json!({ "type": "alarms", "alarms": alarms }).to_string());
            self.last_alarms = Some(alarms);
        }
        for e in self
            .control
            .events()
            .iter()
            .filter(|e| e.seq > self.last_event_seq)
        {
            msgs.push(json!({ "type": "event", "event": crate::state::event_json(e) }).to_string());
        }
        if let Some(last) = self.control.events().back() {
            self.last_event_seq = last.seq;
        }
        if !msgs.is_empty() {
            self.broadcast(&msgs);
        }
    }

    pub fn push_gate(&mut self) {
        let m = json!({ "type": "gate", "graphics": self.control.graphics_json() }).to_string();
        self.broadcast(&[m]);
    }

    pub fn push_metrics(&mut self, now_ms: u64) {
        let m =
            json!({ "type": "metrics", "health": self.control.health_json(now_ms) }).to_string();
        self.broadcast(&[m]);
    }

    fn broadcast(&mut self, msgs: &[String]) {
        self.subscribers
            .retain(|s| msgs.iter().all(|m| s.send(m.clone()).is_ok()));
    }

    /// Adds an event socket subscriber; it gets the full state first.
    pub fn subscribe(&mut self, now_ms: u64) -> mpsc::Receiver<String> {
        let (tx, rx) = mpsc::channel();
        let first = json!({ "type": "state", "revision": self.control.revision(), "state": self.control.state_json(now_ms) }).to_string();
        let _ = tx.send(first);
        let _ = tx.send(
            json!({ "type": "alarms", "alarms": self.control.alarms_json(now_ms) }).to_string(),
        );
        self.subscribers.push(tx);
        rx
    }

    // ----- dispatch --------------------------------------------------------

    /// Handles one request whose path is already stripped of `/api/v1`,
    /// running any core command inline (under whatever lock the caller
    /// holds). The server uses [`Hub::begin`] and [`Hub::finish`] instead so
    /// the core round trip leaves the hub lock; this is for callers that
    /// hold the hub alone (tests, tools).
    pub fn handle(&mut self, req: &Request, path: &str, now_ms: u64) -> (Response, Outcome) {
        match self.begin(req, path, now_ms) {
            Step::Done(r, o) => (r, o),
            Step::Core { pending, ticket } => {
                let result = {
                    let _turn = Turn::take(ticket);
                    run_core(self.vcore.as_ref(), &pending)
                };
                self.finish(pending, result, now_ms)
            }
        }
    }

    /// The state step of one request (path already stripped of `/api/v1`).
    /// A [`Step::Core`] still needs its core command run, outside the hub
    /// lock, then [`Hub::finish`].
    pub fn begin(&mut self, req: &Request, path: &str, now_ms: u64) -> Step {
        let mut matched_path = false;
        for r in ROUTES {
            if let Some(params) = r.matches(&req.method, path) {
                return self.dispatch(r, &params, req, now_ms);
            }
            if r.matches_path_only(path) {
                matched_path = true;
            }
        }
        if matched_path {
            return Step::Done(
                Response::json_error(
                    405,
                    "method_not_allowed",
                    &format!("{} is not allowed on {path}", req.method),
                    None,
                ),
                Outcome::default(),
            );
        }
        Step::Done(
            Response::json_error(
                404,
                "not_found",
                &format!("no route {path}; see /api/v1/openapi.json"),
                None,
            ),
            Outcome::default(),
        )
    }

    /// The reply step after a core command ran ([`run_core`]); notes the
    /// core's status or failure first, as the poller does.
    pub fn finish(
        &mut self,
        pending: Pending,
        result: Result<Reply, VcoreError>,
        now_ms: u64,
    ) -> (Response, Outcome) {
        let output_op = matches!(
            pending,
            Pending::MixDisable { .. } | Pending::MixEnable { .. }
        );
        let mut sources = None;
        let core = match result {
            Ok(reply) => {
                sources = reply.sources;
                self.control.note_vcore(now_ms, reply.status);
                Ok(())
            }
            Err(e) => {
                if e.is_connection() {
                    self.control.note_vcore_error(now_ms, e.to_string());
                }
                Err(e)
            }
        };
        let out = self.finish_step(pending, core, sources, now_ms);
        if output_op {
            self.output_op_ended(now_ms);
        }
        out
    }

    fn finish_step(
        &mut self,
        pending: Pending,
        core: Result<(), VcoreError>,
        sources: Option<Vec<(String, String)>>,
        now_ms: u64,
    ) -> (Response, Outcome) {
        match pending {
            Pending::MixDisable { changed } => {
                // The state and the render were handled in `begin`; a core
                // failure is a note and an alarm, never a refusal (D-040 d).
                let note = match core {
                    Ok(()) => "ok".to_owned(),
                    Err(e) => format!("mix disable not confirmed: {e}"),
                };
                self.reply(changed, Some(note), now_ms)
            }
            Pending::MixEnable { cleans } => match core {
                Ok(()) => {
                    // A CLEAN that came in while this waited has its
                    // MIX_DISABLE queued behind this enable: the later
                    // press wins, so the mode stays clean and this NORMAL
                    // is answered 409 `superseded_by_clean` (D-040 d).
                    let r = self.control.normal_confirmed(now_ms, cleans);
                    self.mutation(r, Some("ok".to_owned()), now_ms)
                }
                Err(e) => (
                    Response::json_error(
                        503,
                        "video_core_unavailable",
                        &format!(
                            "mix enable not confirmed, output stays {}: {e}",
                            self.control.output().as_str()
                        ),
                        None,
                    ),
                    Outcome::default(),
                ),
            },
            Pending::ListSources => {
                // The senders' names (what `selectSource` takes). The core
                // may hold a first list up to 1.5 s while discovery runs
                // (M4-07), longer than this client waits, and a held list
                // delays a CLEAN queued behind it; asking without holding
                // up MIX_DISABLE is card M4-12's.
                let v = match core {
                    Ok(()) => {
                        let names: Vec<String> = sources
                            .unwrap_or_default()
                            .into_iter()
                            .map(|(name, _url)| name)
                            .collect();
                        json!({ "available": true, "message": null, "sources": names })
                    }
                    Err(e) => {
                        json!({ "available": false, "message": e.to_string(), "sources": [] })
                    }
                };
                (Response::json(200, &v), Outcome::default())
            }
            Pending::SelectSource(_) => match core {
                Ok(()) => self.mutation(Ok(true), Some("ok".to_owned()), now_ms),
                Err(e) => {
                    let (status, code) = match e {
                        VcoreError::NotAvailable | VcoreError::Failed(_) => (503, "not_available"),
                        VcoreError::BadRequest => (400, "bad_request"),
                        _ => (503, "video_core_unavailable"),
                    };
                    (
                        Response::json_error(status, code, &e.to_string(), None),
                        Outcome::default(),
                    )
                }
            },
        }
    }

    fn core_step(&self, pending: Pending) -> Step {
        Step::Core {
            pending,
            ticket: CoreTurns::draw(&self.turns),
        }
    }

    fn dispatch(&mut self, r: &Route, params: &[String], req: &Request, now_ms: u64) -> Step {
        let body = match parse_body(req) {
            Ok(b) => b,
            Err(resp) => return Step::Done(resp, Outcome::default()),
        };
        let if_revision = match if_revision(req, &body) {
            Ok(v) => v,
            Err(resp) => return Step::Done(resp, Outcome::default()),
        };
        let none = Outcome::default();
        let ok = |v: Value| Step::Done(Response::json(200, &v), none);
        match r.id {
            "getHealth" => ok(self.control.health_json(now_ms)),
            "getMetrics" => Step::Done(
                Response::text(200, &self.control.metrics_text(now_ms)),
                none,
            ),
            "getState" => ok(self.control.state_json(now_ms)),
            "getOpenapi" => ok(crate::openapi::document()),
            "listShows" => ok(self.list_shows()),
            "getShow" => ok(self.control.show_json()),
            "loadShow" => self.load_show(&params[0], if_revision, now_ms).into(),
            "listGraphics" => ok(self.control.graphics_json()),
            "getGraphic" => match self.control.resolve_graphic(&params[0]) {
                Ok(id) => ok(self.control.graphic_json(id).unwrap_or(Value::Null)),
                Err(e) => Step::Done(refusal(&e), none),
            },
            "takeGraphic" | "outGraphic" | "toggleGraphic" => {
                let id = match self.control.resolve_graphic(&params[0]) {
                    Ok(id) => id,
                    Err(e) => return Step::Done(refusal(&e), none),
                };
                let result = match r.id {
                    "takeGraphic" => self.control.take(now_ms, Some(id), if_revision),
                    "outGraphic" => self.control.out(now_ms, Some(id), if_revision),
                    _ => self.control.toggle(now_ms, id, if_revision),
                };
                self.mutation(result, None, now_ms).into()
            }
            "takeAll" => {
                let result = self.control.take(now_ms, None, if_revision);
                self.mutation(result, None, now_ms).into()
            }
            "outAll" => {
                let result = self.control.out(now_ms, None, if_revision);
                self.mutation(result, None, now_ms).into()
            }
            "getOutput" => ok(self.control.output_json()),
            "cleanOutput" => {
                // The safe direction: state first and straight to the
                // render, so every graphic drops even if the core is
                // unreachable or stalled; then the core, which is the
                // authority for the mix, outside the hub lock. The scene is
                // sent even when nothing changed: CLEAN re-asserts.
                // CLEAN always reasserts to the render and the core, so it
                // always announces (review r6 N5), and its MIX_DISABLE is
                // an output operation in flight until `finish` (N4).
                let changed = self.control.clean(now_ms);
                self.output_op_started(now_ms);
                self.publish_scene();
                self.core_step(Pending::MixDisable { changed })
            }
            "normalOutput" => {
                if let Some(rev) = if_revision
                    && rev != self.control.revision()
                {
                    return Step::Done(
                        refusal(&Refusal::Revision {
                            expected: rev,
                            current: self.control.revision(),
                        }),
                        none,
                    );
                }
                // The core first: the mode only reads normal once the mix
                // is back, and only if no CLEAN came in meanwhile
                // (`finish`). The token goes before the core enables it,
                // and no commit vouches for anything until it is done (N4).
                self.output_op_started(now_ms);
                self.core_step(Pending::MixEnable {
                    cleans: self.control.cleans(),
                })
            }
            "listChannels" => ok(Value::Array(vec![self.control.channel_json(now_ms)])),
            "getChannel" => match channel(&params[0]) {
                Ok(()) => ok(self.control.channel_json(now_ms)),
                Err(resp) => Step::Done(resp, none),
            },
            "listSources" => match channel(&params[0]) {
                Ok(()) => self.core_step(Pending::ListSources),
                Err(resp) => Step::Done(resp, none),
            },
            "selectSource" => match channel(&params[0]) {
                Ok(()) => match source_name(&body) {
                    Ok(name) => self.core_step(Pending::SelectSource(name)),
                    Err(resp) => Step::Done(resp, none),
                },
                Err(resp) => Step::Done(resp, none),
            },
            "getAlarms" => ok(self.control.alarms_json(now_ms)),
            "ackAlarms" => {
                self.control.ack_alarms(now_ms);
                self.mutation(Ok(true), None, now_ms).into()
            }
            "listEvents" => {
                let since = req
                    .query
                    .iter()
                    .find(|(k, _)| k == "since")
                    .and_then(|(_, v)| v.parse::<u64>().ok())
                    .unwrap_or(0);
                ok(self.control.events_json(since))
            }
            other => Step::Done(
                Response::json_error(
                    500,
                    "internal",
                    &format!("route {other} has no handler"),
                    None,
                ),
                none,
            ),
        }
    }

    fn mutation(
        &mut self,
        result: Result<bool, Refusal>,
        vcore_note: Option<String>,
        now_ms: u64,
    ) -> (Response, Outcome) {
        match result {
            Ok(changed) => {
                if changed {
                    self.announce(now_ms);
                    self.publish_scene();
                }
                self.reply(changed, vcore_note, now_ms)
            }
            Err(e) => (refusal(&e), Outcome::default()),
        }
    }

    /// The 200 body of a mutation: `changed`, the revision and the state.
    fn reply(&self, changed: bool, vcore_note: Option<String>, now_ms: u64) -> (Response, Outcome) {
        let mut v = json!({
            "changed": changed,
            "revision": self.control.revision(),
            "state": self.control.state_json(now_ms),
        });
        if let Some(n) = vcore_note {
            v["video_core"] = Value::String(n);
        }
        (
            Response::json(200, &v),
            Outcome {
                scene_changed: changed,
            },
        )
    }

    fn list_shows(&self) -> Value {
        let current = self.control.show().map(|s| s.path.clone());
        let mut shows = Vec::new();
        if let Some(dir) = &self.shows_dir
            && let Ok(rd) = std::fs::read_dir(dir)
        {
            let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
            entries.sort();
            for p in entries {
                let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                    continue;
                };
                if p.extension().and_then(|e| e.to_str()) != Some("toml") || !is_show_name(stem) {
                    continue;
                }
                let (valid, problems) = match std::fs::read_to_string(&p)
                    .map_err(|e| ShowErrors {
                        problems: vec![crate::show::ShowProblem {
                            location: None,
                            message: e.to_string(),
                        }],
                    })
                    .and_then(|t| ShowFile::from_toml_str(&p.display().to_string(), &t))
                {
                    Ok(_) => (true, Vec::new()),
                    Err(e) => (false, e.problems.iter().map(|p| p.to_string()).collect()),
                };
                shows.push(json!({
                    "name": stem,
                    "path": p.to_string_lossy(),
                    "valid": valid,
                    "problems": problems,
                    "loaded": current.as_deref() == Some(p.as_path()),
                }));
            }
        }
        json!({
            "dir": self.shows_dir.as_ref().map(|d| d.to_string_lossy().into_owned()),
            "current": self.control.show().map(|s| s.name.clone()),
            "shows": shows,
        })
    }

    fn load_show(
        &mut self,
        name: &str,
        if_revision: Option<u64>,
        now_ms: u64,
    ) -> (Response, Outcome) {
        let none = Outcome::default();
        if !is_show_name(name) {
            return (
                Response::json_error(
                    400,
                    "bad_request",
                    "a show name is 1 to 64 of [A-Za-z0-9._-], not starting with a dot",
                    None,
                ),
                none,
            );
        }
        let Some(dir) = &self.shows_dir else {
            return (
                Response::json_error(409, "no_show", "no shows.dir is configured", None),
                none,
            );
        };
        let path = dir.join(format!("{name}.toml"));
        match load_show(&path) {
            Ok(show) => {
                let r = self
                    .control
                    .load_show(now_ms, show, if_revision)
                    .map(|()| true);
                self.mutation(r, None, now_ms)
            }
            Err(e) => (show_refused(&e), none),
        }
    }
}

/// The `name` of a `PUT /channels/{ch}/source` body.
fn source_name(body: &Value) -> Result<String, Response> {
    let Some(name) = body
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
    else {
        return Err(Response::json_error(
            400,
            "bad_request",
            "body must be {\"name\": \"<source>\"}",
            None,
        ));
    };
    if name.len() > 256 {
        return Err(Response::json_error(
            400,
            "bad_request",
            "source name longer than 256 bytes",
            None,
        ));
    }
    Ok(name.to_owned())
}

impl Route {
    fn matches_path_only(&self, path: &str) -> bool {
        let mut want = self.path.split('/');
        let mut have = path.split('/');
        loop {
            match (want.next(), have.next()) {
                (None, None) => return true,
                (Some(w), Some(h)) if w.starts_with('{') && !h.is_empty() => {}
                (Some(w), Some(h)) if w == h => {}
                _ => return false,
            }
        }
    }
}

fn channel(ch: &str) -> Result<(), Response> {
    if ch == "1" {
        Ok(())
    } else {
        Err(Response::json_error(
            404,
            "not_found",
            &format!("no channel {ch}; this release has channel 1"),
            None,
        ))
    }
}

fn parse_body(req: &Request) -> Result<Value, Response> {
    if req.body.is_empty() {
        return Ok(Value::Object(Default::default()));
    }
    if let Some(ct) = req.header("content-type")
        && !ct.starts_with("application/json")
    {
        return Err(Response::json_error(
            415,
            "bad_request",
            "body must be application/json",
            None,
        ));
    }
    serde_json::from_slice::<Value>(&req.body)
        .map_err(|e| {
            Response::json_error(400, "bad_request", &format!("body is not JSON: {e}"), None)
        })
        .and_then(|v| {
            if v.is_object() {
                Ok(v)
            } else {
                Err(Response::json_error(
                    400,
                    "bad_request",
                    "body must be a JSON object",
                    None,
                ))
            }
        })
}

fn if_revision(req: &Request, body: &Value) -> Result<Option<u64>, Response> {
    if let Some(v) = body.get("if_revision") {
        return v.as_u64().map(Some).ok_or_else(|| {
            Response::json_error(
                400,
                "bad_request",
                "if_revision must be a non-negative integer",
                None,
            )
        });
    }
    if let Some((_, v)) = req.query.iter().find(|(k, _)| k == "if_revision") {
        return v.parse::<u64>().map(Some).map_err(|_| {
            Response::json_error(
                400,
                "bad_request",
                "if_revision must be a non-negative integer",
                None,
            )
        });
    }
    Ok(None)
}

fn refusal(e: &Refusal) -> Response {
    Response::json_error(e.status(), e.code(), &e.message(), None)
}

fn show_refused(e: &ShowErrors) -> Response {
    let first = e.problems.first();
    let mut v = json!({
        "error": {
            "code": "show_refused",
            "message": first.map(|p| p.message.clone()).unwrap_or_else(|| "show refused".to_owned()),
            "problems": e.problems.iter().map(|p| p.to_string()).collect::<Vec<_>>(),
        }
    });
    if let Some(w) = first.and_then(|p| p.location.clone()) {
        v["error"]["where"] = Value::String(w);
    }
    Response::json(422, &v)
}

/// Strips `/api/v1` from a path; `/health` is also accepted bare.
pub fn api_path(path: &str) -> Option<&str> {
    if path == "/health" {
        return Some("/health");
    }
    let rest = path.strip_prefix(crate::API_PREFIX)?;
    if rest.is_empty() {
        Some("/")
    } else if rest.starts_with('/') {
        Some(rest.trim_end_matches('/').max("/"))
    } else {
        None
    }
}

/// Resolves the shows directory for a config, if any.
pub fn shows_dir(cfg: &crate::config::ControlConfig) -> Option<&Path> {
    cfg.shows_dir.as_deref()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::OutputMode;
    use crate::state::tests::show;

    fn req(method: &str, path: &str, body: &str) -> Request {
        let (p, q) = path.split_once('?').unwrap_or((path, ""));
        Request {
            method: method.into(),
            path: p.into(),
            query: q
                .split('&')
                .filter(|s| !s.is_empty())
                .map(|kv| {
                    let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
                    (k.to_owned(), v.to_owned())
                })
                .collect(),
            headers: if body.is_empty() {
                vec![]
            } else {
                vec![("content-type".into(), "application/json".into())]
            },
            body: body.as_bytes().to_vec(),
        }
    }

    fn hub() -> Hub {
        let mut c = Control::new(0);
        c.load_show(0, show(), None).unwrap();
        Hub::new(c, None, None, None)
    }

    fn call(h: &mut Hub, method: &str, path: &str, body: &str) -> (u16, Value) {
        let r = req(method, path, body);
        let (resp, _) = h.handle(&r, api_path(&r.path).unwrap(), 1);
        let v: Value = serde_json::from_slice(&resp.body).unwrap_or(Value::Null);
        (resp.status, v)
    }

    #[test]
    fn routes_match_and_misses_are_typed() {
        let mut h = hub();
        assert_eq!(call(&mut h, "GET", "/api/v1/health", "").0, 200);
        assert_eq!(call(&mut h, "GET", "/health", "").0, 200);
        assert_eq!(
            call(&mut h, "GET", "/api/v1/nope", "").1["error"]["code"],
            "not_found"
        );
        assert_eq!(
            call(&mut h, "DELETE", "/api/v1/health", "").1["error"]["code"],
            "method_not_allowed"
        );
        assert_eq!(call(&mut h, "GET", "/api/v1/channels/2", "").0, 404);
        assert_eq!(
            call(&mut h, "GET", "/api/v1/graphics/logo", "").1["name"],
            "logo"
        );
        assert_eq!(
            call(&mut h, "GET", "/api/v1/graphics/1002", "").1["name"],
            "stripe"
        );
        assert_eq!(
            call(&mut h, "GET", "/api/v1/graphics/zzz", "").1["error"]["code"],
            "no_such_graphic"
        );
        assert_eq!(api_path("/api/v1"), Some("/"));
        assert_eq!(api_path("/api/v1/x/"), Some("/x"));
        assert_eq!(api_path("/api/v2/x"), None);
        assert_eq!(api_path("/other"), None);
    }

    #[test]
    fn take_out_toggle_and_revisions_over_http() {
        let mut h = hub();
        let rev = h.control.revision();
        let (s, v) = call(&mut h, "POST", "/api/v1/graphics/logo/take", "");
        assert_eq!(s, 200);
        assert_eq!(v["changed"], true);
        assert_eq!(v["revision"], rev + 1);
        assert_eq!(v["state"]["graphics"][0]["taken"], true);
        // Idempotent.
        let (_, v) = call(&mut h, "POST", "/api/v1/graphics/logo/take", "");
        assert_eq!(v["changed"], false);
        // if_revision in the body and in the query.
        let (s, v) = call(&mut h, "POST", "/api/v1/take", "{\"if_revision\": 1}");
        assert_eq!(s, 409);
        assert_eq!(v["error"]["code"], "revision_mismatch");
        let (s, _) = call(
            &mut h,
            "POST",
            &format!("/api/v1/take?if_revision={}", rev + 1),
            "",
        );
        assert_eq!(s, 200);
        assert_eq!(h.control.taken().len(), 2);
        let (_, v) = call(&mut h, "POST", "/api/v1/graphics/stripe/toggle", "");
        assert_eq!(v["state"]["graphics"][1]["taken"], false);
        let (_, v) = call(&mut h, "POST", "/api/v1/out", "");
        assert_eq!(v["changed"], true);
        assert!(h.control.taken().is_empty());
        // Bad bodies.
        assert_eq!(call(&mut h, "POST", "/api/v1/take", "[1]").0, 400);
        assert_eq!(
            call(&mut h, "POST", "/api/v1/take", "{\"if_revision\": -1}").0,
            400
        );
        assert_eq!(call(&mut h, "POST", "/api/v1/take", "nope").0, 400);
        let mut r = req("POST", "/api/v1/take", "{}");
        r.headers[0].1 = "text/plain".into();
        assert_eq!(h.handle(&r, "/take", 1).0.status, 415);
    }

    #[test]
    fn clean_without_a_core_still_clears_and_normal_refuses() {
        let mut h = hub();
        call(&mut h, "POST", "/api/v1/take", "");
        let (s, v) = call(&mut h, "POST", "/api/v1/output/clean", "");
        assert_eq!(s, 200);
        assert_eq!(v["state"]["output"]["mode"], "clean");
        assert!(
            v["video_core"]
                .as_str()
                .unwrap()
                .starts_with("mix disable not confirmed")
        );
        assert!(h.control.taken().is_empty());
        let (s, v) = call(&mut h, "POST", "/api/v1/take", "");
        assert_eq!(s, 409);
        assert_eq!(v["error"]["code"], "clean_on");
        // NORMAL needs the core.
        let (s, v) = call(&mut h, "POST", "/api/v1/output/normal", "");
        assert_eq!(s, 503);
        assert_eq!(v["error"]["code"], "video_core_unavailable");
        assert_eq!(h.control.output(), OutputMode::Clean);
        // Sources without a core.
        let (_, v) = call(&mut h, "GET", "/api/v1/channels/1/sources", "");
        assert_eq!(v["available"], false);
        let (s, _) = call(
            &mut h,
            "PUT",
            "/api/v1/channels/1/source",
            "{\"name\": \"cam\"}",
        );
        assert_eq!(s, 503);
        assert_eq!(
            call(&mut h, "PUT", "/api/v1/channels/1/source", "{}").0,
            400
        );
        // Alarms and events.
        let (_, v) = call(&mut h, "GET", "/api/v1/alarms", "");
        assert!(v["count"].as_u64().unwrap() >= 2);
        let (_, v) = call(&mut h, "POST", "/api/v1/alarms/ack", "");
        assert_eq!(v["state"]["alarms"]["unseen"], 0);
        let (_, v) = call(&mut h, "GET", "/api/v1/events?since=0", "");
        assert!(v.as_array().unwrap().len() >= 3);
    }

    #[test]
    fn shows_are_listed_and_refused_with_locations() {
        let dir = std::env::temp_dir().join(format!("notele-api-shows-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("bad.toml"), "format = \"x\"\n").unwrap();
        std::fs::write(dir.join("ok.toml"), "format = \"notele-show\"\nschema_version = 1\nsport = \"missing.toml\"\ngraphics = [\"g.toml\"]\n").unwrap();
        std::fs::write(dir.join(".hidden.toml"), "").unwrap();
        std::fs::write(dir.join("notes.txt"), "").unwrap();
        let mut h = Hub::new(Control::new(0), None, None, Some(dir.clone()));
        let (_, v) = call(&mut h, "GET", "/api/v1/shows", "");
        let shows = v["shows"].as_array().unwrap();
        assert_eq!(shows.len(), 2);
        assert_eq!(shows[0]["name"], "bad");
        assert_eq!(shows[0]["valid"], false);
        assert_eq!(shows[1]["valid"], true);
        // Loading: a missing sport file is a located refusal.
        let (s, v) = call(&mut h, "POST", "/api/v1/shows/ok/load", "");
        assert_eq!(s, 422);
        assert_eq!(v["error"]["code"], "show_refused");
        assert!(
            v["error"]["where"]
                .as_str()
                .unwrap()
                .contains("missing.toml:1:1")
        );
        assert!(h.control.show().is_none());
        assert_eq!(call(&mut h, "POST", "/api/v1/shows/../x/load", "").0, 404);
        assert_eq!(
            call(&mut h, "POST", "/api/v1/shows/no.such/load", "").0,
            422
        );
        let (s, v) = call(&mut h, "GET", "/api/v1/show", "");
        assert_eq!(s, 200);
        assert!(v.is_null());
    }

    #[test]
    fn event_pushes_only_on_change() {
        let mut h = hub();
        let rx = h.subscribe(0);
        assert_eq!(rx.try_iter().count(), 2); // state + alarms on subscribe
        h.push_events(1);
        // First push after subscribe: last_state was never set, so one state
        // and one alarms message, plus the show event line.
        let n = rx.try_iter().count();
        assert!(n >= 2, "{n}");
        h.push_events(2);
        assert_eq!(rx.try_iter().count(), 0);
        call(&mut h, "POST", "/api/v1/take", "");
        h.push_events(3);
        let msgs: Vec<String> = rx.try_iter().collect();
        assert!(msgs.iter().any(|m| m.contains("\"type\":\"state\"")));
        assert!(
            msgs.iter()
                .any(|m| m.contains("\"type\":\"event\"") && m.contains("take all graphics"))
        );
        drop(rx);
        h.push_metrics(4);
        assert!(h.subscribers.is_empty());
    }

    #[test]
    fn core_turns_are_served_in_ticket_order_and_survive_a_panic() {
        let turns = Arc::new(CoreTurns::default());
        let order = Arc::new(Mutex::new(Vec::new()));
        // Tickets drawn 0, 1, 2 (as under the hub lock); the threads start
        // in reverse order and the later ones sleep less, so only the
        // ticket order can explain a sorted result.
        let tickets: Vec<Ticket> = (0..3).map(|_| CoreTurns::draw(&turns)).collect();
        let mut handles = Vec::new();
        for (i, t) in tickets.into_iter().enumerate().rev() {
            let order = order.clone();
            handles.push(std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(5 * i as u64));
                let n = t.number();
                let _turn = Turn::take(t);
                order.lock().unwrap().push(n);
                std::thread::sleep(std::time::Duration::from_millis(10));
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(*order.lock().unwrap(), vec![0, 1, 2]);
        // A turn whose holder panics is still released.
        let t = CoreTurns::draw(&turns);
        let r = std::thread::spawn(move || {
            let _turn = Turn::take(t);
            panic!("holder died");
        })
        .join();
        assert!(r.is_err());
        let t = CoreTurns::draw(&turns);
        drop(Turn::take(t)); // would hang if the panic lost the turn
        // A ticket lost before its turn (a panic between drawing it and
        // taking the turn) is skipped, whether it is lost while an earlier
        // turn is out or while it is the one being served.
        let first = CoreTurns::draw(&turns);
        let lost = CoreTurns::draw(&turns);
        let after = CoreTurns::draw(&turns);
        let r = std::thread::spawn(move || {
            let _t = lost;
            panic!("lost before its turn");
        })
        .join();
        assert!(r.is_err());
        drop(Turn::take(first));
        let lost_now = CoreTurns::draw(&turns);
        let last = CoreTurns::draw(&turns);
        drop(Turn::take(after)); // would hang if `lost` jammed the queue
        drop(lost_now);
        drop(Turn::take(last)); // would hang if `lost_now` jammed the queue
    }

    #[test]
    fn begin_defers_core_commands_and_finish_replies() {
        let mut h = hub();
        // A read is done in one step.
        let r = req("GET", "/api/v1/health", "");
        assert!(matches!(h.begin(&r, "/health", 1), Step::Done(..)));
        // CLEAN: the state is clean before the core is asked, the ticket is
        // drawn, and the reply carries the core's verdict.
        call(&mut h, "POST", "/api/v1/take", "");
        let r = req("POST", "/api/v1/output/clean", "");
        let Step::Core { pending, ticket } = h.begin(&r, "/output/clean", 2) else {
            panic!("CLEAN must defer the core command");
        };
        assert_eq!(pending, Pending::MixDisable { changed: true });
        assert_eq!(ticket.number(), 0);
        assert_eq!(h.control.output(), OutputMode::Clean);
        assert!(h.control.taken().is_empty());
        let result = {
            let _turn = Turn::take(ticket);
            run_core(h.vcore.as_ref(), &pending)
        };
        assert!(result.is_err());
        let (resp, out) = h.finish(pending, result, 3);
        assert_eq!(resp.status, 200);
        assert!(out.scene_changed);
        let v: Value = serde_json::from_slice(&resp.body).unwrap();
        assert!(
            v["video_core"]
                .as_str()
                .unwrap()
                .starts_with("mix disable not confirmed")
        );
        // NORMAL defers too and leaves the mode alone until the core says
        // yes.
        let r = req("POST", "/api/v1/output/normal", "");
        let Step::Core { pending, ticket } = h.begin(&r, "/output/normal", 4) else {
            panic!("NORMAL must defer the core command");
        };
        assert_eq!(pending, Pending::MixEnable { cleans: 1 });
        assert_eq!(ticket.number(), 1);
        assert_eq!(h.control.output(), OutputMode::Clean);
        drop(ticket);
        let (resp, _) = h.finish(pending, Err(VcoreError::Timeout), 5);
        assert_eq!(resp.status, 503);
        assert_eq!(h.control.output(), OutputMode::Clean);
    }

    /// A list reply from the core (M4-07) becomes the senders' names; a
    /// refusal with a reason is `available: false` with that reason.
    #[test]
    fn list_sources_reports_the_cores_senders() {
        let mut h = hub();
        let r = req("GET", "/api/v1/channels/1/sources", "");
        let Step::Core { pending, .. } = h.begin(&r, "/channels/1/sources", 1) else {
            panic!("a list must defer the core command");
        };
        let mut reply = Reply::new(0, notele_ipc::vcore::result::OK);
        reply.sources = Some(vec![
            (
                "HOST (Cam 1)".to_owned(),
                "ndi://cam1.example:5961".to_owned(),
            ),
            ("HOST (Cam 2)".to_owned(), String::new()),
        ]);
        let (resp, _) = h.finish(pending, Ok(reply), 2);
        assert_eq!(resp.status, 200);
        let v: Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(v["available"], true);
        assert_eq!(v["sources"], json!(["HOST (Cam 1)", "HOST (Cam 2)"]));
        let Step::Core { pending, .. } = h.begin(&r, "/channels/1/sources", 3) else {
            panic!("a list must defer the core command");
        };
        let (resp, _) = h.finish(pending, Err(VcoreError::Failed("no NDI runtime".into())), 4);
        let v: Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(v["available"], false);
        assert!(
            v["message"].as_str().unwrap().contains("no NDI runtime"),
            "{v}"
        );
    }

    /// NORMAL then CLEAN before the core confirmed the NORMAL: the CLEAN's
    /// MIX_DISABLE is queued behind the MIX_ENABLE, so the later press wins
    /// whichever finish runs first; the NORMAL is answered 409
    /// `superseded_by_clean` and never flips the mode back.
    #[test]
    fn a_clean_during_a_pending_normal_wins() {
        for clean_finishes_first in [false, true] {
            let mut h = hub();
            call(&mut h, "POST", "/api/v1/output/clean", "");
            assert_eq!(h.control.output(), OutputMode::Clean);
            let r = req("POST", "/api/v1/output/normal", "");
            let Step::Core {
                pending: normal, ..
            } = h.begin(&r, "/output/normal", 10)
            else {
                panic!("NORMAL must defer the core command");
            };
            // The CLEAN comes in while NORMAL waits for its core reply;
            // nothing changes (already clean), and it still counts.
            let r = req("POST", "/api/v1/output/clean", "");
            let Step::Core { pending: clean, .. } = h.begin(&r, "/output/clean", 11) else {
                panic!("CLEAN must defer the core command");
            };
            assert_eq!(clean, Pending::MixDisable { changed: false });
            let ok = || Ok(Reply::new(0, notele_ipc::vcore::result::OK));
            let (normal_resp, clean_resp) = if clean_finishes_first {
                let c = h.finish(clean, ok(), 12).0;
                (h.finish(normal, ok(), 13).0, c)
            } else {
                let n = h.finish(normal, ok(), 12).0;
                (n, h.finish(clean, ok(), 13).0)
            };
            assert_eq!(normal_resp.status, 409);
            let v: Value = serde_json::from_slice(&normal_resp.body).unwrap();
            assert_eq!(v["error"]["code"], "superseded_by_clean");
            assert_eq!(clean_resp.status, 200);
            let v: Value = serde_json::from_slice(&clean_resp.body).unwrap();
            assert_eq!(v["state"]["output"]["mode"], "clean");
            assert_eq!(h.control.output(), OutputMode::Clean);
            assert!(
                h.control
                    .events()
                    .iter()
                    .any(|e| e.message.contains("superseded"))
            );
            // A NORMAL that begins after the CLEAN is not superseded.
            let r = req("POST", "/api/v1/output/normal", "");
            let Step::Core { pending, .. } = h.begin(&r, "/output/normal", 14) else {
                panic!("NORMAL must defer the core command");
            };
            let (resp, _) = h.finish(pending, ok(), 15);
            assert_eq!(resp.status, 200);
            assert_eq!(h.control.output(), OutputMode::Normal);
        }
    }
}
