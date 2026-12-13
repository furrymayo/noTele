//! Request routing: each API path to its state operation. [`ROUTES`] is the
//! one list of what the API offers; the OpenAPI document is built from it
//! (`crate::openapi`) and [`Hub::handle`] dispatches by it.
//!
//! The [`Hub`] owns the state and the two local links (video core socket,
//! render link). It is shared behind one mutex by the connection threads and
//! the background poller (`crate::server`); a request holds the lock for its
//! own work only, which for video-core commands includes the socket round
//! trip (bounded by `vcore::REQUEST_TIMEOUT`).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};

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
        "Panel key 31 (1 s hold), Shift+F12. Sends MIX_ENABLE; graphics stay out until TAKE. 503 `video_core_unavailable` if the core did not confirm (the mode stays clean).",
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

/// The control process's shared core.
///
/// The video-core client sits behind its own lock so the background status
/// poll (`crate::server`) can make its round trip without holding the hub:
/// a CLEAN arriving meanwhile waits for the socket, not for the whole
/// state. Lock order: hub, then vcore; the poller never holds vcore while
/// taking the hub.
pub struct Hub {
    pub control: Control,
    pub vcore: Option<Arc<Mutex<VcoreClient>>>,
    pub render: Option<RenderLink>,
    pub shows_dir: Option<PathBuf>,
    /// Event socket subscribers.
    pub subscribers: Vec<mpsc::Sender<String>>,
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
            subscribers: Vec::new(),
            last_state: None,
            last_alarms: None,
            last_event_seq: 0,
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

    /// Handles one request whose path is already stripped of `/api/v1`.
    pub fn handle(&mut self, req: &Request, path: &str, now_ms: u64) -> (Response, Outcome) {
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
            return (
                Response::json_error(
                    405,
                    "method_not_allowed",
                    &format!("{} is not allowed on {path}", req.method),
                    None,
                ),
                Outcome::default(),
            );
        }
        (
            Response::json_error(
                404,
                "not_found",
                &format!("no route {path}; see /api/v1/openapi.json"),
                None,
            ),
            Outcome::default(),
        )
    }

    fn dispatch(
        &mut self,
        r: &Route,
        params: &[String],
        req: &Request,
        now_ms: u64,
    ) -> (Response, Outcome) {
        let body = match parse_body(req) {
            Ok(b) => b,
            Err(resp) => return (resp, Outcome::default()),
        };
        let if_revision = match if_revision(req, &body) {
            Ok(v) => v,
            Err(resp) => return (resp, Outcome::default()),
        };
        let none = Outcome::default();
        let ok = |v: Value| (Response::json(200, &v), none);
        match r.id {
            "getHealth" => ok(self.control.health_json(now_ms)),
            "getMetrics" => (
                Response::text(200, &self.control.metrics_text(now_ms)),
                none,
            ),
            "getState" => ok(self.control.state_json(now_ms)),
            "getOpenapi" => ok(crate::openapi::document()),
            "listShows" => ok(self.list_shows()),
            "getShow" => ok(self.control.show_json()),
            "loadShow" => self.load_show(&params[0], if_revision, now_ms),
            "listGraphics" => ok(self.control.graphics_json()),
            "getGraphic" => match self.control.resolve_graphic(&params[0]) {
                Ok(id) => ok(self.control.graphic_json(id).unwrap_or(Value::Null)),
                Err(e) => (refusal(&e), none),
            },
            "takeGraphic" | "outGraphic" | "toggleGraphic" => {
                let id = match self.control.resolve_graphic(&params[0]) {
                    Ok(id) => id,
                    Err(e) => return (refusal(&e), none),
                };
                let result = match r.id {
                    "takeGraphic" => self.control.take(now_ms, Some(id), if_revision),
                    "outGraphic" => self.control.out(now_ms, Some(id), if_revision),
                    _ => self.control.toggle(now_ms, id, if_revision),
                };
                self.mutation(result, None, now_ms)
            }
            "takeAll" => {
                let result = self.control.take(now_ms, None, if_revision);
                self.mutation(result, None, now_ms)
            }
            "outAll" => {
                let result = self.control.out(now_ms, None, if_revision);
                self.mutation(result, None, now_ms)
            }
            "getOutput" => ok(self.control.output_json()),
            "cleanOutput" => self.clean(now_ms),
            "normalOutput" => self.normal(if_revision, now_ms),
            "listChannels" => ok(Value::Array(vec![self.control.channel_json(now_ms)])),
            "getChannel" => match channel(&params[0]) {
                Ok(()) => ok(self.control.channel_json(now_ms)),
                Err(resp) => (resp, none),
            },
            "listSources" => match channel(&params[0]) {
                Ok(()) => ok(self.list_sources(now_ms)),
                Err(resp) => (resp, none),
            },
            "selectSource" => match channel(&params[0]) {
                Ok(()) => self.select_source(&body, now_ms),
                Err(resp) => (resp, none),
            },
            "getAlarms" => ok(self.control.alarms_json(now_ms)),
            "ackAlarms" => {
                self.control.ack_alarms(now_ms);
                self.mutation(Ok(true), None, now_ms)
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
            other => (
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
                    self.publish_scene();
                }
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
            Err(e) => (refusal(&e), Outcome::default()),
        }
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

    fn vcore_call<F>(&mut self, now_ms: u64, f: F) -> Result<(), VcoreError>
    where
        F: FnOnce(&mut VcoreClient) -> Result<notele_ipc::vcore::Reply, VcoreError>,
    {
        let Some(vc) = &self.vcore else {
            let e = VcoreError::Connect("no video_core.socket is configured".to_owned());
            self.control.note_vcore_error(now_ms, e.to_string());
            return Err(e);
        };
        let outcome = match vc.lock() {
            Ok(mut vc) => f(&mut vc),
            Err(_) => Err(VcoreError::Io("video core client lock poisoned".to_owned())),
        };
        match outcome {
            Ok(reply) => {
                self.control.note_vcore(now_ms, reply.status);
                Ok(())
            }
            Err(e) => {
                if e.is_connection() {
                    self.control.note_vcore_error(now_ms, e.to_string());
                }
                Err(e)
            }
        }
    }

    fn clean(&mut self, now_ms: u64) -> (Response, Outcome) {
        // The safe direction: state first, so the render drops every graphic
        // even if the core is unreachable; then the core, which is the
        // authority for the mix.
        let changed = self.control.clean(now_ms);
        let core = self.vcore_call(now_ms, |vc| vc.mix_disable());
        let note = match core {
            Ok(()) => "ok".to_owned(),
            Err(e) => format!("mix disable not confirmed: {e}"),
        };
        self.mutation(Ok(changed), Some(note), now_ms)
    }

    fn normal(&mut self, if_revision: Option<u64>, now_ms: u64) -> (Response, Outcome) {
        if let Some(r) = if_revision
            && r != self.control.revision()
        {
            return (
                refusal(&Refusal::Revision {
                    expected: r,
                    current: self.control.revision(),
                }),
                Outcome::default(),
            );
        }
        // The core first: the mode only reads normal once the mix is back.
        match self.vcore_call(now_ms, |vc| vc.mix_enable()) {
            Ok(()) => {
                let r = self.control.normal(now_ms, None);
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
        }
    }

    fn list_sources(&mut self, now_ms: u64) -> Value {
        // The core answers NOT_AVAILABLE until card M4-07 gives it an NDI
        // input; a list reply format is defined there. Until then the honest
        // answer is "not available" with the reason.
        match self.vcore_call(now_ms, |vc| vc.list_sources()) {
            Ok(()) => json!({ "available": true, "message": null, "sources": [] }),
            Err(e) => json!({ "available": false, "message": e.to_string(), "sources": [] }),
        }
    }

    fn select_source(&mut self, body: &Value, now_ms: u64) -> (Response, Outcome) {
        let Some(name) = body
            .get("name")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        else {
            return (
                Response::json_error(
                    400,
                    "bad_request",
                    "body must be {\"name\": \"<source>\"}",
                    None,
                ),
                Outcome::default(),
            );
        };
        if name.len() > 256 {
            return (
                Response::json_error(
                    400,
                    "bad_request",
                    "source name longer than 256 bytes",
                    None,
                ),
                Outcome::default(),
            );
        }
        let name = name.to_owned();
        let result = self.vcore_call(now_ms, |vc| vc.select_source(&name));
        match result {
            Ok(()) => self.mutation(Ok(true), Some("ok".to_owned()), now_ms),
            Err(e) => {
                let (status, code) = match e {
                    VcoreError::NotAvailable => (503, "not_available"),
                    VcoreError::BadRequest => (400, "bad_request"),
                    _ => (503, "video_core_unavailable"),
                };
                (
                    Response::json_error(status, code, &e.to_string(), None),
                    Outcome::default(),
                )
            }
        }
    }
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
}
