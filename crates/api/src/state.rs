//! The control process's state (SPEC §14, card M5-10): the loaded show, what
//! is taken, the output mode, what the video core and the render last
//! reported, alarms, and a bounded event log. Pure: no sockets, no clock
//! reads of its own (callers pass `now`), so every rule is tested without
//! I/O. The server (`crate::server`) owns one `Control` behind a mutex, calls
//! the video core and the render around these methods, and serialises the
//! results with [`Control::state_json`].
//!
//! Revisions: `revision` is the scene revision (SPEC §9.4). It changes only
//! when the scene the render should draw changes (load, take, out, clean) so
//! the render's `scene_revision` in its gate report tells whether it has
//! applied the latest scene. Idempotent requests that change nothing
//! (taking a taken graphic) leave the revision alone and return the current
//! state (SPEC §14 "idempotent where the meaning allows").

use std::collections::{BTreeSet, VecDeque};
use std::time::Duration;

use notele_core::gate::{CutReason, GateState, GateThresholds};
use notele_core::scene::{Graphic, GraphicId, SceneSnapshot};
use notele_ipc::rtmon::{RtReport, State as RtState};
use notele_ipc::scene::{GateReport, GraphicGate, ImageLoad, RenderHealth};
use notele_ipc::vcore::VcoreStatus;
use serde_json::{Value, json};

use crate::gpu::{GpuSample, GpuView, GpuWatch, NotReady};
use crate::show::LoadedShow;

/// The output mode (UI.md §4.7).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputMode {
    /// Composited: graphics may air.
    Normal,
    /// Emergency clean: the mix is disabled at the video core; every graphic
    /// is out. `NORMAL` re-enables the mix and leaves graphics out.
    Clean,
}

impl OutputMode {
    pub fn as_str(self) -> &'static str {
        match self {
            OutputMode::Normal => "normal",
            OutputMode::Clean => "clean",
        }
    }
}

/// The video core as last seen through its control socket.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VcoreView {
    pub connected: bool,
    pub status: Option<VcoreStatus>,
    /// When `status` was received (caller clock, ms).
    pub at_ms: u64,
    /// What the last failed socket operation said; cleared on success.
    pub last_error: Option<String>,
}

/// The render as last seen on the control -> render link.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RenderView {
    pub connected: bool,
    pub report: Option<GateReport>,
    pub at_ms: u64,
    /// Frame counters received (`RENDER_HEALTH`), oldest first, covering at
    /// most [`MISSED_WINDOW`] plus one report; cleared on disconnect and
    /// when the counters go backwards (a restarted render).
    pub health: VecDeque<(u64, RenderHealth)>,
}

/// The window the missed rate is measured over.
pub const MISSED_WINDOW: Duration = Duration::from_secs(10);
/// Least span of reports before a missed rate is given (a fresh render).
pub const MISSED_MIN_SPAN: Duration = Duration::from_secs(2);
/// Share of frames out without the render's layer (missed), over
/// [`MISSED_WINDOW`], from which the `render_degraded` alarm is raised. On
/// the first-use workstation whole runs at 6500 MHz missed 0.003 to 0.04 %
/// of frames and runs latched at 810 MHz 59.5 to 61.4 % (render summaries
/// of card t_18ac951a; docs/STATUS.md); 5 % is clear of both, and at
/// 5 % a taken graphic is already off air for a second at a time several
/// times a minute.
pub const MISSED_ALARM_PCT: f64 = 5.0;

impl RenderView {
    /// The share of frames that went out without the render's layer, so
    /// without graphics, over the newest [`MISSED_WINDOW`], with the frame
    /// count it is based on (review r1 of card t_18ac951a, item 3): every
    /// frame the core captured in the window (taken by the render or not)
    /// minus those the render published by their deadline. So it counts
    /// frames never taken, taken frames held clean by the degraded state,
    /// late ones (skipped or committed past the deadline), read misses and
    /// failures alike. `None` until the reports span [`MISSED_MIN_SPAN`] or
    /// when no frame arrived in it.
    pub fn missed_pct(&self) -> Option<(f64, u64)> {
        let (t1, last) = self.health.back()?;
        let (t0, first) = self.health.front()?;
        if t1.saturating_sub(*t0) < MISSED_MIN_SPAN.as_millis() as u64 {
            return None;
        }
        let d = |f: fn(&RenderHealth) -> u64| f(last).saturating_sub(f(first));
        let frames = d(|h| h.frames_taken) + d(|h| h.frames_not_taken);
        if frames == 0 {
            return None;
        }
        let missed = frames.saturating_sub(d(|h| h.frames_committed));
        Some((100.0 * missed as f64 / frames as f64, frames))
    }
}

/// The video core's and the render's RT monitor reports (D-075, card
/// t_91918edb): `None` = unknown (not received: an older peer, a core that
/// answers `RT_STATUS` with `NOT_AVAILABLE` or `BAD_REQUEST`, a render not
/// connected). An unknown report raises no alarm and gates nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RtView {
    pub core: Option<RtReport>,
    pub render: Option<RtReport>,
}

impl RtView {
    fn known(&self) -> impl Iterator<Item = (&'static str, &RtReport)> {
        [("video core", &self.core), ("render", &self.render)]
            .into_iter()
            .filter_map(|(w, r)| r.as_ref().map(|r| (w, r)))
    }

    /// The channel's RT state: `incomplete` if any report is, else
    /// `starting` if any is, else `unknown` if a report is missing, else
    /// `complete` if any asked for anything, else `off`.
    pub fn state(&self) -> &'static str {
        let any = |s: RtState| self.known().any(|(_, r)| r.state == s);
        if any(RtState::Incomplete) {
            "incomplete"
        } else if any(RtState::Starting) {
            "starting"
        } else if self.core.is_none() || self.render.is_none() {
            "unknown"
        } else if any(RtState::Complete) {
            "complete"
        } else {
            "off"
        }
    }

    /// The status-block code of [`RtView::state`]: 0 unknown, 1 off, 2
    /// starting, 3 complete, 4 incomplete.
    pub fn state_code(&self) -> u64 {
        match self.state() {
            "off" => 1,
            "starting" => 2,
            "complete" => 3,
            "incomplete" => 4,
            _ => 0,
        }
    }

    /// Some known report is required.
    pub fn required(&self) -> bool {
        self.known().any(|(_, r)| r.required)
    }

    /// The reporters that are required and in `state`.
    fn required_in(&self, state: RtState) -> Vec<(&'static str, &RtReport)> {
        self.known()
            .filter(|(_, r)| r.required && r.state == state)
            .collect()
    }

    /// Why TAKE is held back now (the 409 code): a required reporter
    /// incomplete (`rt_incomplete`) or starting (`rt_starting`).
    pub fn take_block(&self) -> Option<&'static str> {
        if !self.required_in(RtState::Incomplete).is_empty() {
            Some("rt_incomplete")
        } else if !self.required_in(RtState::Starting).is_empty() {
            Some("rt_starting")
        } else {
            None
        }
    }

    /// One line per incomplete reporter: who, required or not, and the
    /// threads that lack their grant.
    pub fn incomplete_text(&self) -> String {
        self.known()
            .filter(|(_, r)| r.state == RtState::Incomplete)
            .map(|(w, r)| {
                let bad: Vec<String> = r
                    .threads
                    .iter()
                    .filter(|t| {
                        t.outcome.is_bad() || t.outcome == notele_ipc::rtmon::Outcome::Exited
                    })
                    .take(4)
                    .map(|t| {
                        if t.detail.is_empty() {
                            format!("{} {}", t.name, t.outcome.as_str())
                        } else {
                            format!("{} {} ({})", t.name, t.outcome.as_str(), t.detail)
                        }
                    })
                    .collect();
                format!(
                    "{w}{}: {}",
                    if r.required { " (required)" } else { "" },
                    bad.join("; ")
                )
            })
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// Why a request was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// `if_revision` did not match (409).
    Revision { expected: u64, current: u64 },
    /// No show is loaded (409).
    NoShow,
    /// No such graphic in the loaded show (404).
    NoGraphic(String),
    /// The output is clean: TAKE is disabled until NORMAL (409).
    CleanOn,
    /// A CLEAN came in while this NORMAL waited for the video core; the
    /// later press wins and the output stays clean (409).
    SupersededByClean,
    /// The GPU's memory clock is measured below the host's threshold and
    /// the host config refuses TAKE then (409; card t_18ac951a).
    GpuSlow { mem_clock_mhz: u32, min_mhz: u32 },
    /// The GPU is not measured slow, but the clock has not yet held at or
    /// above the threshold for `[gpu] settle_ms` with the render connected,
    /// or the last reading failed (409 `gpu_settling` / `gpu_unread`;
    /// review r1 of card t_18ac951a).
    GpuNotReady {
        why: NotReady,
        mem_clock_mhz: Option<u32>,
        min_mhz: u32,
        settle_ms: u64,
        error: Option<String>,
    },
    /// A required RT report is incomplete (409 `rt_incomplete`; D-075):
    /// which, and what lacks its grant.
    RtIncomplete { what: String },
    /// A required RT report is still starting (409 `rt_starting`).
    RtStarting { who: String },
}

impl Refusal {
    pub fn status(&self) -> u16 {
        match self {
            Refusal::NoGraphic(_) => 404,
            _ => 409,
        }
    }
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::Revision { .. } => "revision_mismatch",
            Refusal::NoShow => "no_show",
            Refusal::NoGraphic(_) => "no_such_graphic",
            Refusal::CleanOn => "clean_on",
            Refusal::SupersededByClean => "superseded_by_clean",
            Refusal::GpuSlow { .. } => "gpu_slow",
            Refusal::GpuNotReady {
                why: NotReady::Unread,
                ..
            } => "gpu_unread",
            Refusal::GpuNotReady { .. } => "gpu_settling",
            Refusal::RtIncomplete { .. } => "rt_incomplete",
            Refusal::RtStarting { .. } => "rt_starting",
        }
    }
    pub fn message(&self) -> String {
        match self {
            Refusal::RtIncomplete { what } => format!(
                "RT INCOMPLETE: TAKE refused: real-time protection is required on this channel \
                 ([rt] require, --rt-require) and not every requested thread holds its grant: \
                 {what}. Graphics stay out until it is complete (alarm rt_incomplete; \
                 docs/RUNBOOK.md §4)"
            ),
            Refusal::RtStarting { who } => format!(
                "RT STARTING: TAKE refused: the {who}'s required real-time protection has not \
                 settled yet (a requested thread is not seen or not registered; at most 10 s \
                 after it starts). Wait a few seconds and press TAKE again"
            ),
            Refusal::Revision { expected, current } => {
                format!("if_revision {expected} but the current revision is {current}")
            }
            Refusal::NoShow => "no show is loaded".to_owned(),
            Refusal::NoGraphic(g) => format!("no graphic `{g}` in the loaded show"),
            Refusal::CleanOn => {
                "the output is clean; POST /output/normal first, then TAKE".to_owned()
            }
            Refusal::SupersededByClean => {
                "a CLEAN came in before the video core confirmed this NORMAL; the output stays clean"
                    .to_owned()
            }
            Refusal::GpuSlow {
                mem_clock_mhz,
                min_mhz,
            } => gpu_slow_message(*mem_clock_mhz, *min_mhz, "TAKE refused"),
            Refusal::GpuNotReady {
                why,
                mem_clock_mhz,
                min_mhz,
                settle_ms,
                error,
            } => {
                let settle_s = settle_ms.div_ceil(1000);
                let rule = format!(
                    "TAKE is allowed once the GPU memory clock has held at or above {min_mhz} MHz \
                     for {settle_s} s with the render running ([gpu] settle_ms)"
                );
                match why {
                    NotReady::RenderDown => format!(
                        "GPU SETTLING: TAKE refused: the render is not connected, so the GPU \
                         memory clock cannot be judged under its load. {rule}"
                    ),
                    NotReady::Unread => format!(
                        "GPU UNREAD: TAKE refused: the GPU memory clock could not be read ({}), \
                         so a slow GPU would not be seen. Check that nvidia-smi answers on this \
                         host. {rule}; [gpu] refuse_take = false goes live without the watch",
                        error.as_deref().unwrap_or("no reading")
                    ),
                    NotReady::Settling { held_ms } => format!(
                        "GPU SETTLING: TAKE refused: the memory clock is {} and has held at or \
                         above {min_mhz} MHz for {:.0} s of the {settle_s} s this host needs \
                         ([gpu] settle_ms). For the first seconds after the render starts the \
                         driver runs the clock fast and may then drop it, so an early reading \
                         proves nothing. Wait {} s and press TAKE again; if the clock drops, \
                         alarm gpu_slow says what to do",
                        mem_clock_mhz.map_or("unknown".to_owned(), |m| format!("{m} MHz")),
                        (*held_ms as f64 / 1000.0).floor(),
                        settle_ms.saturating_sub(*held_ms).div_ceil(1000).max(1) + 2,
                    ),
                }
            }
        }
    }
}

/// What the operator reads when the GPU is slow: the clock, the threshold,
/// what it does to the show and what to do (RUNBOOK §2.8a).
pub fn gpu_slow_message(mem_clock_mhz: u32, min_mhz: u32, what: &str) -> String {
    format!(
        "GPU SLOW: memory clock {mem_clock_mhz} MHz, below the {min_mhz} MHz this host needs \
         ([gpu] min_mem_clock_mhz); the render will miss frames and graphics will drop out. \
         {what}. Start the GPU keep-alive (scripts/hil/gpu-keepalive.sh, docs/RUNBOOK.md 2.8a) \
         and wait for this alarm to clear"
    )
}

/// One line of the event log (also the `state` of the event socket's
/// `event` messages).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub seq: u64,
    pub at_ms: u64,
    pub kind: &'static str,
    pub message: String,
}

/// An alarm as the API shows it (UI.md §4.6: count in the top bar, SEEN
/// acknowledges).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alarm {
    pub code: &'static str,
    pub severity: &'static str,
    pub message: String,
}

/// Most events kept.
pub const EVENT_LOG_MAX: usize = 256;
/// A gate report older than this means the render is not reporting.
pub const RENDER_STALE: Duration = Duration::from_millis(1000);
/// A video-core status older than this means the core is not reporting.
pub const VCORE_STALE: Duration = Duration::from_millis(1000);
/// How long the render may draw an older scene revision than control's
/// before `scene_not_applied` is raised (card t_6b752483). Every TAKE,
/// OUT, CLEAN, NORMAL and show load makes a new revision, and the render's
/// report of it arrives only after: control publishes the scene at once,
/// the render applies it between two frames (at most one frame, 16.7 ms at
/// 59.94), reports its revision on its 100 ms beat
/// (`notele_render::process`), and control reads the report within one
/// 10 ms poll (`server::RENDER_PERIOD`): up to about 127 ms on every
/// ordinary press. Alarming on that lag put an amber alarm on every TAKE
/// of the operator's dry run, which clears by itself and so teaches
/// operators to ignore alarms. 500 ms is four times that path, so jitter
/// of three missed report beats stays quiet, and half of [`RENDER_STALE`],
/// so a render that has stopped applying scenes but still reports is
/// named within 30 frames of the press it did not apply.
pub const SCENE_APPLY_GRACE: Duration = Duration::from_millis(500);
/// Most unapplied revisions remembered (only the oldest one's time matters;
/// the bound keeps a render that never applies from growing the list).
const UNAPPLIED_MAX: usize = 64;

#[derive(Debug)]
pub struct Control {
    revision: u64,
    show: Option<LoadedShow>,
    taken: BTreeSet<GraphicId>,
    output: OutputMode,
    vcore: VcoreView,
    render: RenderView,
    events: VecDeque<Event>,
    next_seq: u64,
    /// Alarms the operator has acknowledged (by code) and the alarm set at
    /// that moment; a new alarm code reappearing after it cleared is unseen
    /// again.
    seen: BTreeSet<&'static str>,
    /// Every CLEAN press, changed or not; a NORMAL waiting for the core
    /// compares it to see whether a CLEAN came in meanwhile (D-040 d).
    cleans: u64,
    started_ms: u64,
    /// The GPU clock watch (card t_18ac951a); no watch = no GPU alarms.
    gpu: GpuView,
    /// The RT reports (D-075).
    rt: RtView,
    /// Revisions the connected render has not reported applying, oldest
    /// first, with when control made each (or, for a revision the render
    /// was found behind without a press, when that was first seen). Empty
    /// while the render is caught up. `scene_not_applied` is raised when
    /// the oldest is older than [`SCENE_APPLY_GRACE`].
    unapplied: VecDeque<(u64, u64)>,
    /// Why the live state was not restored at start (D-068 i; alarm
    /// `state_not_restored` until the next change of the scene).
    state_not_restored: Option<String>,
    /// When [`Control::enforce_rt`] last took graphics out (control's
    /// clock, as an event's `at_ms`): the latched amber alarm `rt_took_out`
    /// (D-079, the approved D-075 operator design's P1). Nothing goes back
    /// on air by itself when the protection returns; this stays set until
    /// the operator's next accepted TAKE, OUT, CLEAN, NORMAL or show load
    /// (changed or not, per graphic or all). A refused press does not
    /// clear it.
    rt_took_out: Option<u64>,
    /// The generation whose live-state save failed, and why (alarm
    /// `state_not_saved` until a generation at least as new is committed;
    /// review r6 N1).
    state_not_saved: Option<(u64, String)>,
    /// The generation whose commit-token unlink failed, and why (alarm
    /// `state_token_not_cleared`, red: an older state may be restorable,
    /// until a later unlink succeeds or a generation at least as new is
    /// committed).
    state_token_not_cleared: Option<(u64, String)>,
    /// The newest generation committed to the token this run (`None`:
    /// none yet).
    state_committed: Option<u64>,
    /// The newest generation whose save outcome, of any kind, has been
    /// applied (round 7: a retry waits for a save in flight).
    state_reported: Option<u64>,
    /// Why restoring is disabled for this run (alarm
    /// `state_restore_disabled`; R4).
    state_restore_disabled: Option<String>,
}

impl Control {
    pub fn new(now_ms: u64) -> Control {
        Control {
            revision: 1,
            show: None,
            taken: BTreeSet::new(),
            output: OutputMode::Normal,
            vcore: VcoreView::default(),
            render: RenderView::default(),
            events: VecDeque::new(),
            next_seq: 1,
            seen: BTreeSet::new(),
            cleans: 0,
            started_ms: now_ms,
            gpu: GpuView::default(),
            rt: RtView::default(),
            unapplied: VecDeque::new(),
            state_not_restored: None,
            rt_took_out: None,
            state_not_saved: None,
            state_token_not_cleared: None,
            state_committed: None,
            state_reported: None,
            state_restore_disabled: None,
        }
    }

    /// A new scene revision (load, take, out, clean, normal): the render
    /// has until [`SCENE_APPLY_GRACE`] from now to report it.
    fn bump_revision(&mut self, now_ms: u64) {
        self.revision += 1;
        // The operator has acted since a refused restore: what is taken now
        // is theirs, and the next save records it.
        self.state_not_restored = None;
        if !self.render.connected {
            return;
        }
        if self.unapplied.len() >= UNAPPLIED_MAX {
            // Keep the oldest: its time is the one the alarm reads.
            self.unapplied.remove(1);
        }
        self.unapplied.push_back((self.revision, now_ms));
    }

    /// Since when the render has drawn an older scene than control's, if it
    /// does now.
    pub fn scene_behind_since(&self) -> Option<u64> {
        let r = self.render.report.as_ref()?;
        if r.scene_revision == self.revision {
            return None;
        }
        self.unapplied.front().map(|(_, t)| *t)
    }

    /// Turns the GPU clock watch on (the control config's `[gpu]` table).
    pub fn set_gpu_watch(&mut self, watch: Option<GpuWatch>) {
        self.gpu = GpuView {
            watch,
            // The settle window counts from the render's connection, which
            // the view tracks with or without a watch.
            render_since_ms: self.gpu.render_since_ms,
            ..GpuView::default()
        };
    }
    pub fn gpu(&self) -> &GpuView {
        &self.gpu
    }

    /// Records one GPU reading; logs when the GPU becomes slow or recovers.
    pub fn note_gpu(&mut self, now_ms: u64, reading: Result<GpuSample, String>) {
        let (was_slow, was_unread) = (self.gpu.slow(), self.gpu.unread());
        let was_ready = self.gpu.take_ready();
        self.gpu.note(now_ms, reading);
        let min = self.gpu.watch.as_ref().map_or(0, |w| w.min_mem_clock_mhz);
        let mhz = self.gpu.last.as_ref().map_or(0, |s| s.mem_clock_mhz);
        if self.gpu.slow() && !was_slow {
            self.log(
                now_ms,
                "gpu",
                format!("GPU slow: memory clock {mhz} MHz, below {min} MHz"),
            );
        } else if !self.gpu.slow() && was_slow {
            self.log(
                now_ms,
                "gpu",
                format!("GPU memory clock back to {mhz} MHz (at least {min} MHz)"),
            );
        }
        if self.gpu.unread() && !was_unread {
            let e = self.gpu.last_error.clone().unwrap_or_default();
            self.log(now_ms, "gpu", format!("GPU clock unreadable: {e}"));
        }
        if self.gpu.take_ready() && !was_ready {
            let held = self.gpu.held_ms().unwrap_or(0) as f64 / 1000.0;
            self.log(
                now_ms,
                "gpu",
                format!("GPU memory clock {mhz} MHz, held at or above {min} MHz for {held:.0} s: TAKE allowed"),
            );
        }
    }

    /// Records the render's frame counters (`RENDER_HEALTH`).
    pub fn note_render_health(&mut self, now_ms: u64, h: RenderHealth) {
        let restarted = self
            .render
            .health
            .back()
            .is_some_and(|(_, last)| h.frames_taken < last.frames_taken);
        if restarted {
            self.render.health.clear();
        }
        self.render.health.push_back((now_ms, h));
        let window = MISSED_WINDOW.as_millis() as u64;
        while self.render.health.len() > 2
            && self
                .render
                .health
                .get(1)
                .is_some_and(|(t, _)| now_ms.saturating_sub(*t) >= window)
        {
            self.render.health.pop_front();
        }
        // Bounded whatever the clock does: 10 Hz over the window, with room.
        while self.render.health.len() > 512 {
            self.render.health.pop_front();
        }
    }

    /// The RT reports (D-075).
    pub fn rt(&self) -> &RtView {
        &self.rt
    }

    /// Records the video core's RT report (`RT_STATUS`; `None` = unknown).
    /// Returns `true` when it took every graphic out
    /// ([`Control::enforce_rt`]): the caller publishes the scene.
    pub fn note_core_rt(&mut self, now_ms: u64, report: Option<RtReport>) -> bool {
        self.note_rt(now_ms, "video core", report, |v| &mut v.core)
    }

    /// Records the render's RT report (`RENDER_RT`; `None` = unknown).
    /// Returns as [`Control::note_core_rt`].
    pub fn note_render_rt(&mut self, now_ms: u64, report: Option<RtReport>) -> bool {
        self.note_rt(now_ms, "render", report, |v| &mut v.render)
    }

    /// The core's `RT_STATUS`, or its status request with a connection
    /// error, failed: the core's RT report is unknown at once (logged
    /// once), like a render that disconnects. A core that is gone or
    /// restarting has no RT state; the next core reports `starting`, then
    /// `complete`. An older core's refusal of `RT_STATUS` is unknown too.
    /// Returns as [`Control::note_core_rt`].
    pub fn note_core_rt_error(&mut self, now_ms: u64, e: &crate::vcore::VcoreError) -> bool {
        if self.rt.core.take().is_some() {
            let why = if e.is_connection() {
                format!("the video core is not reachable: {e}")
            } else {
                format!("no report: {e}")
            };
            self.log(now_ms, "rt", format!("video core RT unknown ({why})"));
        }
        self.enforce_rt(now_ms)
    }

    fn note_rt(
        &mut self,
        now_ms: u64,
        who: &'static str,
        report: Option<RtReport>,
        slot: fn(&mut RtView) -> &mut Option<RtReport>,
    ) -> bool {
        let before = slot(&mut self.rt).as_ref().map(|r| (r.state, r.required));
        let after = report.as_ref().map(|r| (r.state, r.required));
        if before != after {
            let line = match &report {
                Some(r) => format!("{who} RT {}: {}", r.state.as_str(), r.summary()),
                None => format!("{who} RT unknown (no report)"),
            };
            self.log(now_ms, "rt", line);
        }
        *slot(&mut self.rt) = report;
        self.enforce_rt(now_ms)
    }

    /// The go-live posture (D-075): while a required RT report is
    /// incomplete nothing stays on air, so every taken graphic is taken out
    /// (logged, a new revision). Returns `true` when it took any out.
    /// Called on every RT report and after a restored take. A take-out
    /// latches `rt_took_out` (D-079): when the protection is back, nothing
    /// returns to air until the operator presses TAKE.
    pub fn enforce_rt(&mut self, now_ms: u64) -> bool {
        if self.rt.take_block() != Some("rt_incomplete") || self.taken.is_empty() {
            return false;
        }
        self.taken.clear();
        self.bump_revision(now_ms);
        self.rt_took_out = Some(now_ms);
        let what = self.rt.incomplete_text();
        self.log(
            now_ms,
            "out",
            format!("every graphic taken out: required real-time protection incomplete: {what}"),
        );
        true
    }

    /// When an RT fault last took graphics out, while the latch
    /// `rt_took_out` is set (D-079; control's clock, as `at_ms`).
    pub fn rt_took_out_at(&self) -> Option<u64> {
        self.rt_took_out
    }

    /// The operator's accepted press (TAKE, OUT, CLEAN, NORMAL, show load;
    /// changed or not): the scene is theirs now, so the RT take-out latch
    /// clears (D-079).
    fn operator_acted(&mut self) {
        self.rt_took_out = None;
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn output(&self) -> OutputMode {
        self.output
    }
    /// How many CLEANs were pressed (each counts, even one that changed
    /// nothing).
    pub fn cleans(&self) -> u64 {
        self.cleans
    }
    pub fn show(&self) -> Option<&LoadedShow> {
        self.show.as_ref()
    }
    pub fn taken(&self) -> &BTreeSet<GraphicId> {
        &self.taken
    }
    pub fn vcore(&self) -> &VcoreView {
        &self.vcore
    }
    pub fn render(&self) -> &RenderView {
        &self.render
    }
    pub fn events(&self) -> &VecDeque<Event> {
        &self.events
    }

    fn log(&mut self, now_ms: u64, kind: &'static str, message: String) {
        if self.events.len() >= EVENT_LOG_MAX {
            self.events.pop_front();
        }
        self.events.push_back(Event {
            seq: self.next_seq,
            at_ms: now_ms,
            kind,
            message,
        });
        self.next_seq += 1;
    }

    fn check_revision(&self, if_revision: Option<u64>) -> Result<(), Refusal> {
        match if_revision {
            Some(r) if r != self.revision => Err(Refusal::Revision {
                expected: r,
                current: self.revision,
            }),
            _ => Ok(()),
        }
    }

    /// Finds a graphic by numeric id or by its graphics-file name.
    pub fn resolve_graphic(&self, key: &str) -> Result<GraphicId, Refusal> {
        let show = self.show.as_ref().ok_or(Refusal::NoShow)?;
        if let Ok(n) = key.parse::<u32>()
            && show.graphics.iter().any(|g| g.graphic.id == GraphicId(n))
        {
            return Ok(GraphicId(n));
        }
        show.graphics
            .iter()
            .find(|g| g.name == key)
            .map(|g| g.graphic.id)
            .ok_or_else(|| Refusal::NoGraphic(key.to_owned()))
    }

    /// Replaces the show. Every graphic starts out; the output mode is kept
    /// (a clean output stays clean). Always a new revision.
    pub fn load_show(
        &mut self,
        now_ms: u64,
        show: LoadedShow,
        if_revision: Option<u64>,
    ) -> Result<(), Refusal> {
        self.check_revision(if_revision)?;
        self.log(
            now_ms,
            "show",
            format!(
                "loaded show `{}` ({} graphics, {} images, sport {}{})",
                show.name,
                show.graphics.len(),
                show.images.len(),
                show.sport.id(),
                show.preset
                    .as_deref()
                    .map(|p| format!(", preset {p}"))
                    .unwrap_or_default()
            ),
        );
        self.show = Some(show);
        self.taken.clear();
        self.bump_revision(now_ms);
        self.operator_acted();
        Ok(())
    }

    /// Takes graphics; `None` = every graphic of the show. Refused while the
    /// output is clean. Returns whether anything changed.
    pub fn take(
        &mut self,
        now_ms: u64,
        which: Option<GraphicId>,
        if_revision: Option<u64>,
    ) -> Result<bool, Refusal> {
        self.check_revision(if_revision)?;
        let show = self.show.as_ref().ok_or(Refusal::NoShow)?;
        if self.output == OutputMode::Clean {
            return Err(Refusal::CleanOn);
        }
        let ids: Vec<GraphicId> = match which {
            Some(id) => {
                if !show.graphics.iter().any(|g| g.graphic.id == id) {
                    return Err(Refusal::NoGraphic(id.0.to_string()));
                }
                vec![id]
            }
            None => show.graphics.iter().map(|g| g.graphic.id).collect(),
        };
        // Going live without the required real-time protection is refused
        // (D-075); what is already taken changes nothing.
        if ids.iter().any(|id| !self.taken.contains(id)) {
            match self.rt.take_block() {
                Some("rt_incomplete") => {
                    return Err(Refusal::RtIncomplete {
                        what: self.rt.incomplete_text(),
                    });
                }
                Some(_) => {
                    let who = self
                        .rt
                        .required_in(RtState::Starting)
                        .iter()
                        .map(|(w, _)| *w)
                        .collect::<Vec<_>>()
                        .join(" and ");
                    return Err(Refusal::RtStarting { who });
                }
                None => {}
            }
        }
        // Going live on a GPU measured too slow to carry the show is
        // refused (card t_18ac951a); a TAKE of what is already taken
        // changes nothing and is not refused.
        if self.gpu.refuses_take() && ids.iter().any(|id| !self.taken.contains(id)) {
            return Err(Refusal::GpuSlow {
                mem_clock_mhz: self.gpu.last.as_ref().map_or(0, |s| s.mem_clock_mhz),
                min_mhz: self.gpu.watch.as_ref().map_or(0, |w| w.min_mem_clock_mhz),
            });
        }
        // Nor on a clock that has not held yet: the driver's start-up P0
        // looks healthy for a few seconds (review r1 of card t_18ac951a).
        if let Some(why) = self.gpu.not_ready()
            && ids.iter().any(|id| !self.taken.contains(id))
        {
            return Err(Refusal::GpuNotReady {
                why,
                mem_clock_mhz: self.gpu.last.as_ref().map(|s| s.mem_clock_mhz),
                min_mhz: self.gpu.watch.as_ref().map_or(0, |w| w.min_mem_clock_mhz),
                settle_ms: self
                    .gpu
                    .watch
                    .as_ref()
                    .map_or(0, |w| w.settle.as_millis() as u64),
                error: self.gpu.last_error.clone(),
            });
        }
        self.operator_acted();
        let mut changed = false;
        for id in ids {
            changed |= self.taken.insert(id);
        }
        if changed {
            self.bump_revision(now_ms);
            self.log(now_ms, "take", self.describe(which, "take"));
        }
        Ok(changed)
    }

    /// Takes graphics out; `None` = all. Allowed in any output mode (the
    /// safe direction never waits).
    pub fn out(
        &mut self,
        now_ms: u64,
        which: Option<GraphicId>,
        if_revision: Option<u64>,
    ) -> Result<bool, Refusal> {
        self.check_revision(if_revision)?;
        let show = self.show.as_ref().ok_or(Refusal::NoShow)?;
        let changed = match which {
            Some(id) => {
                if !show.graphics.iter().any(|g| g.graphic.id == id) {
                    return Err(Refusal::NoGraphic(id.0.to_string()));
                }
                self.taken.remove(&id)
            }
            None => {
                let had = !self.taken.is_empty();
                self.taken.clear();
                had
            }
        };
        self.operator_acted();
        if changed {
            self.bump_revision(now_ms);
            self.log(now_ms, "out", self.describe(which, "out"));
        }
        Ok(changed)
    }

    /// Toggles one graphic (UI.md §8 `/graphics/{id}/toggle`).
    pub fn toggle(
        &mut self,
        now_ms: u64,
        id: GraphicId,
        if_revision: Option<u64>,
    ) -> Result<bool, Refusal> {
        if self.taken.contains(&id) {
            self.out(now_ms, Some(id), if_revision)
        } else {
            self.take(now_ms, Some(id), if_revision)
        }
    }

    fn describe(&self, which: Option<GraphicId>, verb: &str) -> String {
        match which {
            Some(id) => format!("{verb} graphic {} ({})", id.0, self.graphic_name(id)),
            None => format!("{verb} all graphics"),
        }
    }

    fn graphic_name(&self, id: GraphicId) -> String {
        self.show
            .as_ref()
            .and_then(|s| s.graphics.iter().find(|g| g.graphic.id == id))
            .map(|g| g.name.clone())
            .unwrap_or_default()
    }

    /// Emergency clean: every graphic out and the output mode `Clean`. The
    /// caller sends MIX_DISABLE to the video core (before or after; the
    /// video core is the authority for the mix) and records the result with
    /// [`Control::note_vcore`]. Idempotent; always allowed; never refused for
    /// a revision mismatch (the safe direction, UI.md §4.7).
    pub fn clean(&mut self, now_ms: u64) -> bool {
        self.cleans += 1;
        self.operator_acted();
        let changed = self.output != OutputMode::Clean || !self.taken.is_empty();
        if changed {
            self.output = OutputMode::Clean;
            self.taken.clear();
            self.bump_revision(now_ms);
            self.log(now_ms, "clean", "emergency clean".to_owned());
        }
        changed
    }

    /// Back to normal: the mix comes back; graphics stay out until TAKE.
    pub fn normal(&mut self, now_ms: u64, if_revision: Option<u64>) -> Result<bool, Refusal> {
        self.check_revision(if_revision)?;
        self.operator_acted();
        let changed = self.output != OutputMode::Normal;
        if changed {
            self.output = OutputMode::Normal;
            self.bump_revision(now_ms);
            self.log(
                now_ms,
                "normal",
                "output back to normal; graphics stay out".to_owned(),
            );
        }
        Ok(changed)
    }

    /// NORMAL once the video core confirmed MIX_ENABLE. `cleans_at_begin`
    /// is [`Control::cleans`] when the NORMAL request began: if a CLEAN
    /// came in since, its MIX_DISABLE reaches the core after this enable
    /// (request order), so the later press wins and the output stays clean
    /// (D-040 d).
    pub fn normal_confirmed(&mut self, now_ms: u64, cleans_at_begin: u64) -> Result<bool, Refusal> {
        if self.cleans != cleans_at_begin {
            self.log(
                now_ms,
                "normal",
                "NORMAL superseded by a later CLEAN; the output stays clean".to_owned(),
            );
            return Err(Refusal::SupersededByClean);
        }
        self.normal(now_ms, None)
    }

    /// Restores a saved live state at start (D-068 i), after the autoload
    /// show: only onto the same show (name and digest), only graphics the
    /// show has, and graphics taken only with the output normal. A restored
    /// take is not a new TAKE: it was on air before the restart, so the GPU
    /// watch (`gpu_slow`, `gpu_settling`) does not hold it; nothing else is
    /// bypassed. Returns what was restored, or why not (the caller raises
    /// `state_not_restored` with [`Control::note_not_restored`]).
    pub fn restore_live(
        &mut self,
        now_ms: u64,
        saved: &crate::live::LiveState,
    ) -> Result<String, String> {
        // A tombstone (no show was loaded when it was saved, review r3 F9):
        // only the output mode comes back, whatever show is loaded now.
        let Some(saved_show) = saved.show.as_ref() else {
            if !saved.taken.is_empty() {
                return Err("the saved state has no show but graphics taken".to_owned());
            }
            self.output = saved.output;
            self.bump_revision(now_ms);
            let what = format!(
                "restored the output mode {} (no show was loaded when it was saved; nothing taken)",
                self.output.as_str()
            );
            self.log(now_ms, "state", what.clone());
            return Ok(what);
        };
        let Some(show) = self.show.as_ref() else {
            return Err(format!(
                "no show is loaded, the saved state is for show `{}`",
                saved_show.name
            ));
        };
        if show.name != saved_show.name {
            return Err(format!(
                "the saved state is for show `{}`, the loaded show is `{}`",
                saved_show.name, show.name
            ));
        }
        if show.digest != saved_show.digest {
            return Err(format!(
                "show `{}` changed since the state was saved (digest {} now, {} saved)",
                show.name,
                crate::show::hex(&show.digest[..4]),
                crate::show::hex(&saved_show.digest[..4])
            ));
        }
        let ids: BTreeSet<GraphicId> = saved.taken.iter().map(|&n| GraphicId(n)).collect();
        if let Some(missing) = ids
            .iter()
            .find(|id| !show.graphics.iter().any(|g| g.graphic.id == **id))
        {
            return Err(format!(
                "the saved state takes graphic {}, which show `{}` does not have",
                missing.0, show.name
            ));
        }
        if saved.output == OutputMode::Clean && !ids.is_empty() {
            return Err("the saved state is clean with graphics taken".to_owned());
        }
        self.output = saved.output;
        self.taken = ids;
        self.bump_revision(now_ms);
        // A restored take is not a new TAKE, but it is never on air while a
        // required RT report is incomplete (D-075).
        let rt_out = self.enforce_rt(now_ms);
        let what = format!(
            "restored the live state: output {}, taken {}",
            self.output.as_str(),
            if self.taken.is_empty() {
                "none".to_owned()
            } else {
                self.taken
                    .iter()
                    .map(|id| format!("{} ({})", id.0, self.graphic_name(*id)))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        );
        let what = if rt_out {
            format!("{what}; then taken out: required real-time protection incomplete")
        } else {
            what
        };
        self.log(now_ms, "state", what.clone());
        Ok(what)
    }

    /// The saved live state was not restored at start, and why.
    pub fn note_not_restored(&mut self, now_ms: u64, why: String) {
        self.log(
            now_ms,
            "state",
            format!("live state not restored: {why}; every graphic starts out"),
        );
        self.state_not_restored = Some(why);
    }

    /// Generation `generation` was saved and committed. Clears
    /// `state_not_saved` and `state_token_not_cleared` only when they are
    /// about this generation or an older one: a commit that finishes late
    /// never clears a newer failure (review r6 N1).
    pub fn note_committed(&mut self, now_ms: u64, generation: u64) {
        self.state_committed = Some(
            self.state_committed
                .map_or(generation, |c| c.max(generation)),
        );
        if self
            .state_not_saved
            .as_ref()
            .is_some_and(|(g, _)| *g <= generation)
        {
            self.state_not_saved = None;
            self.log(now_ms, "state", "live state saved again".to_owned());
        }
        if self
            .state_token_not_cleared
            .as_ref()
            .is_some_and(|(g, _)| *g <= generation)
        {
            self.state_token_not_cleared = None;
            self.log(
                now_ms,
                "state",
                "commit token replaced by a valid one".to_owned(),
            );
        }
    }

    /// The save of `generation` failed. Raised (or kept, if it is about a
    /// newer generation) only when nothing as new is committed: an older
    /// failure never overwrites a newer confirmed commit.
    pub fn note_save_failed(&mut self, now_ms: u64, generation: u64, error: String) {
        if self.state_committed.is_some_and(|c| c >= generation) {
            return;
        }
        if self
            .state_not_saved
            .as_ref()
            .is_some_and(|(g, _)| *g > generation)
        {
            return;
        }
        if self.state_not_saved.as_ref().map(|(_, e)| e.as_str()) != Some(error.as_str()) {
            self.log(now_ms, "state", format!("live state not saved: {error}"));
        }
        self.state_not_saved = Some((generation, error));
    }

    /// The token's unlink before change `generation`. A failure raises the
    /// red alarm for that generation; a success clears an alarm about this
    /// generation or an older one (the token is gone, so nothing older is
    /// vouched for any more).
    pub fn note_unlink(&mut self, now_ms: u64, generation: u64, result: Result<(), String>) {
        match result {
            Ok(()) => {
                if self
                    .state_token_not_cleared
                    .as_ref()
                    .is_some_and(|(g, _)| *g <= generation)
                {
                    self.state_token_not_cleared = None;
                    self.log(now_ms, "state", "commit token cleared again".to_owned());
                }
            }
            Err(e) => {
                if self.state_committed.is_some_and(|c| c >= generation)
                    || self
                        .state_token_not_cleared
                        .as_ref()
                        .is_some_and(|(g, _)| *g > generation)
                {
                    return;
                }
                if self
                    .state_token_not_cleared
                    .as_ref()
                    .map(|(_, m)| m.as_str())
                    != Some(e.as_str())
                {
                    self.log(now_ms, "state", format!("commit token not cleared: {e}"));
                }
                self.state_token_not_cleared = Some((generation, e));
            }
        }
    }

    /// Why the newest uncommitted save failed, if it did.
    pub fn state_not_saved(&self) -> Option<&str> {
        self.state_not_saved.as_ref().map(|(_, e)| e.as_str())
    }

    pub fn state_token_not_cleared(&self) -> Option<&str> {
        self.state_token_not_cleared
            .as_ref()
            .map(|(_, e)| e.as_str())
    }

    /// The newest generation committed this run.
    pub fn state_committed(&self) -> Option<u64> {
        self.state_committed
    }

    /// A save outcome of `generation` (whatever it was) has been applied.
    pub fn note_save_reported(&mut self, generation: u64) {
        self.state_reported = Some(
            self.state_reported
                .map_or(generation, |r| r.max(generation)),
        );
    }

    /// The newest generation whose save outcome has been applied.
    pub fn state_reported(&self) -> Option<u64> {
        self.state_reported
    }

    /// Restoring is disabled for this run, and why (R4).
    pub fn note_restore_disabled(&mut self, now_ms: u64, why: String) {
        self.log(
            now_ms,
            "state",
            format!("live state restore disabled: {why}; saving goes on"),
        );
        self.state_restore_disabled = Some(why);
    }

    /// Records a video-core reply or push.
    pub fn note_vcore(&mut self, now_ms: u64, status: Option<VcoreStatus>) {
        let was = self.vcore.connected;
        self.vcore.connected = true;
        self.vcore.last_error = None;
        if let Some(s) = status {
            if self.vcore.status.as_ref().map(|p| p.input_signal) != Some(s.input_signal) {
                let word = input_word(s.input_signal);
                self.log(now_ms, "input", format!("video core input: {word}"));
            }
            self.vcore.status = Some(s);
            self.vcore.at_ms = now_ms;
        }
        if !was {
            self.log(now_ms, "vcore", "video core connected".to_owned());
        }
    }

    /// Records a video-core socket failure.
    pub fn note_vcore_error(&mut self, now_ms: u64, error: String) {
        if self.vcore.connected || self.vcore.last_error.as_deref() != Some(error.as_str()) {
            self.log(now_ms, "vcore", format!("video core: {error}"));
        }
        self.vcore.connected = false;
        self.vcore.last_error = Some(error);
    }

    /// Records the render's connection state.
    pub fn note_render_connected(&mut self, now_ms: u64, connected: bool) {
        if self.render.connected != connected {
            // The GPU's settle window starts again with every connection
            // (review r1 of card t_18ac951a).
            self.gpu.note_render(now_ms, connected);
            self.log(
                now_ms,
                "render",
                if connected {
                    "render connected".to_owned()
                } else {
                    "render disconnected".to_owned()
                },
            );
        }
        self.render.connected = connected;
        // A new connection gets the current scene on connect; what an old
        // one had not applied no longer counts.
        self.unapplied.clear();
        if !connected {
            self.render.report = None;
            self.render.health.clear();
            // A gone render's RT report says nothing about the next one.
            if self.rt.render.take().is_some() {
                self.log(now_ms, "rt", "render RT unknown (disconnected)".to_owned());
            }
        }
    }

    /// Records a gate report. Returns `true` when any gate state changed
    /// (the `gate` event).
    pub fn note_gate_report(&mut self, now_ms: u64, report: GateReport) -> bool {
        let changed = self.render.report.as_ref().map(|p| {
            p.graphics
                .iter()
                .map(|g| (g.id, g.state))
                .collect::<Vec<_>>()
        }) != Some(report.graphics.iter().map(|g| (g.id, g.state)).collect());
        if changed {
            for g in &report.graphics {
                let prev = self
                    .render
                    .report
                    .as_ref()
                    .and_then(|p| p.graphics.iter().find(|x| x.id == g.id))
                    .map(|x| x.state);
                if prev != Some(g.state) {
                    self.log(
                        now_ms,
                        "gate",
                        format!(
                            "graphic {} ({}): {}",
                            g.id.0,
                            self.graphic_name(g.id),
                            gate_word(&g.state)
                        ),
                    );
                }
            }
        }
        // What the render has now applied (card t_6b752483).
        let applied = report.scene_revision;
        if applied == self.revision {
            self.unapplied.clear();
        } else {
            if applied < self.revision {
                self.unapplied.retain(|(r, _)| *r > applied);
            }
            // Behind without a press control timed (a render that reports
            // an old or foreign revision): count from now.
            if self.unapplied.is_empty() {
                self.unapplied.push_back((self.revision, now_ms));
            }
        }
        self.render.report = Some(report);
        self.render.at_ms = now_ms;
        changed
    }

    /// The scene the render should draw now (SPEC §9.4).
    pub fn snapshot(&self) -> SceneSnapshot {
        let (graphics, images) = match &self.show {
            Some(show) => (
                show.graphics
                    .iter()
                    .map(|g| Graphic {
                        taken: self.output == OutputMode::Normal
                            && self.taken.contains(&g.graphic.id),
                        ..g.graphic.clone()
                    })
                    .collect(),
                show.images.clone(),
            ),
            None => (Vec::new(), Vec::new()),
        };
        SceneSnapshot {
            revision: self.revision,
            graphics,
            images,
        }
    }

    pub fn thresholds(&self) -> GateThresholds {
        self.show
            .as_ref()
            .map(|s| s.thresholds)
            .unwrap_or_else(|| GateThresholds::for_limit(notele_core::gate::WRONG_LINE_LIMIT_M))
    }

    /// The gate the render reports for `id`, if it reports at all.
    pub fn gate_of(&self, id: GraphicId) -> Option<&GraphicGate> {
        self.render
            .report
            .as_ref()
            .and_then(|r| r.graphics.iter().find(|g| g.id == id))
    }

    /// The current alarms, in display order.
    pub fn alarms(&self, now_ms: u64) -> Vec<Alarm> {
        let mut out = Vec::new();
        if self.output == OutputMode::Clean {
            out.push(Alarm {
                code: "clean_on",
                severity: "red",
                message: "CLEAN IS ON: every graphic is off air until NORMAL, then TAKE".to_owned(),
            });
        }
        if !self.vcore.connected {
            out.push(Alarm {
                code: "vcore_unreachable",
                severity: "red",
                message: format!(
                    "video core control socket unreachable{}",
                    self.vcore
                        .last_error
                        .as_deref()
                        .map(|e| format!(": {e}"))
                        .unwrap_or_default()
                ),
            });
        } else if self.vcore.status.is_some()
            && now_ms.saturating_sub(self.vcore.at_ms) > VCORE_STALE.as_millis() as u64
        {
            out.push(Alarm {
                code: "vcore_stale",
                severity: "red",
                message: format!(
                    "video core has not reported for {} ms",
                    now_ms.saturating_sub(self.vcore.at_ms)
                ),
            });
        }
        if let Some(s) = &self.vcore.status {
            match s.input_signal {
                1 => out.push(Alarm {
                    code: "input_no_signal",
                    severity: "red",
                    message: "input: no signal (output is black, graphics cut)".to_owned(),
                }),
                2 => out.push(Alarm {
                    code: "input_wrong_format",
                    severity: "red",
                    message: "input: wrong format (output is black, graphics cut)".to_owned(),
                }),
                _ => {}
            }
            if self.output == OutputMode::Normal && !s.mix_enabled {
                out.push(Alarm {
                    code: "mix_disabled",
                    severity: "amber",
                    message: "video core mix is disabled while the output mode is normal"
                        .to_owned(),
                });
            }
        }
        if self.show.is_none() {
            out.push(Alarm {
                code: "no_show",
                severity: "amber",
                message: "no show is loaded".to_owned(),
            });
        }
        if !self.render.connected {
            out.push(Alarm {
                code: "render_unreachable",
                severity: if self.taken.is_empty() {
                    "amber"
                } else {
                    "red"
                },
                message: "render not connected: nothing is drawn".to_owned(),
            });
        } else if let Some(r) = &self.render.report {
            if now_ms.saturating_sub(self.render.at_ms) > RENDER_STALE.as_millis() as u64 {
                out.push(Alarm {
                    code: "render_stale",
                    severity: "red",
                    message: format!(
                        "render has not reported for {} ms",
                        now_ms.saturating_sub(self.render.at_ms)
                    ),
                });
            }
            // A new revision reaches the render's report up to ~127 ms
            // after the press on every ordinary TAKE; only a lag past
            // SCENE_APPLY_GRACE is a fault (card t_6b752483).
            if let Some(since) = self.scene_behind_since()
                && now_ms.saturating_sub(since) >= SCENE_APPLY_GRACE.as_millis() as u64
            {
                out.push(Alarm {
                    code: "scene_not_applied",
                    severity: "amber",
                    // No running age in the text: the event socket pushes
                    // the alarm list whenever it changes.
                    message: format!(
                        "render draws scene revision {} but control is at {} (not applied within {} ms)",
                        r.scene_revision,
                        self.revision,
                        SCENE_APPLY_GRACE.as_millis()
                    ),
                });
            }
            for id in &self.taken {
                if let Some(g) = r.graphics.iter().find(|g| g.id == *id)
                    && !matches!(g.state, GateState::On | GateState::FadingIn { .. })
                {
                    out.push(Alarm {
                        code: "graphic_held",
                        severity: "amber",
                        message: format!(
                            "graphic {} ({}) taken but {}",
                            id.0,
                            self.graphic_name(*id),
                            gate_word(&g.state)
                        ),
                    });
                }
            }
            // SPEC §9.4: an image that fails to load, fails its hash or
            // exceeds the limits leaves its graphic undrawn and raises an
            // alarm (red when the graphic is taken: the operator asked for
            // it and it is not on air).
            let refused: Vec<GraphicId> = r
                .graphics
                .iter()
                .filter(|g| g.image == ImageLoad::Refused)
                .map(|g| g.id)
                .collect();
            if !refused.is_empty() {
                out.push(Alarm {
                    code: "image_refused",
                    severity: if refused.iter().any(|id| self.taken.contains(id)) {
                        "red"
                    } else {
                        "amber"
                    },
                    message: format!(
                        "image refused by the render, not drawn: {}",
                        refused
                            .iter()
                            .map(|id| format!("graphic {} ({})", id.0, self.graphic_name(*id)))
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                });
            }
        }
        // Card t_18ac951a: the render missing its deadline shows as a rate,
        // and a slow GPU shows before anything is taken.
        if self.render.connected
            && let Some((pct, frames)) = self.render.missed_pct()
            && pct >= MISSED_ALARM_PCT
        {
            out.push(Alarm {
                code: "render_degraded",
                severity: if self.taken.is_empty() {
                    "amber"
                } else {
                    "red"
                },
                message: format!(
                    "render missed {pct:.0} % of the last {frames} frames: they went out without graphics (late, not taken, or held off while degraded){}",
                    if self.gpu.slow() {
                        "; the GPU is slow (see gpu_slow)"
                    } else {
                        ""
                    }
                ),
            });
        }
        if self.gpu.slow() {
            let mhz = self.gpu.last.as_ref().map_or(0, |s| s.mem_clock_mhz);
            let min = self.gpu.watch.as_ref().map_or(0, |w| w.min_mem_clock_mhz);
            let refuse = self.gpu.watch.as_ref().is_some_and(|w| w.refuse_take);
            let settle_s = self
                .gpu
                .watch
                .as_ref()
                .map_or(0, |w| w.settle.as_millis() as u64)
                .div_ceil(1000);
            out.push(Alarm {
                code: "gpu_slow",
                severity: "red",
                message: gpu_slow_message(
                    mhz,
                    min,
                    &if refuse {
                        format!(
                            "TAKE is refused until the clock has held at or above it for {settle_s} s"
                        )
                    } else {
                        "TAKE is allowed (refuse_take = false)".to_owned()
                    },
                ),
            });
        }
        if self.rt.state() == "incomplete" {
            let red = self.rt.take_block() == Some("rt_incomplete");
            out.push(Alarm {
                code: "rt_incomplete",
                severity: if red { "red" } else { "amber" },
                message: format!(
                    "REAL-TIME PROTECTION INCOMPLETE: {}. {}",
                    self.rt.incomplete_text(),
                    if red {
                        "It is required: TAKE is refused and every graphic was taken out until it is \
                         complete. Restart the process named from the local session (docs/RUNBOOK.md \
                         §4, §6)"
                    } else {
                        "Not required: TAKE is allowed, but a CPU-heavy job on this host can make \
                         graphics drop out (D-075)"
                    }
                ),
            });
        }
        // D-079 (P1 of the approved D-075 operator design): the latch says
        // graphics were taken out by an RT fault and are still out; nothing
        // goes back on air by itself.
        if self.rt_took_out.is_some() {
            out.push(Alarm {
                code: "rt_took_out",
                severity: "amber",
                message: match self.rt.take_block() {
                    Some("rt_incomplete") => "RT FAULT TOOK GRAPHICS OUT: every graphic was taken \
                         out because the required real-time protection is incomplete (alarm \
                         rt_incomplete); they stay out while it is. Once it is back nothing goes on \
                         air by itself: TAKE puts them back"
                        .to_owned(),
                    Some(_) => "RT FAULT TOOK GRAPHICS OUT: every graphic was taken out by a \
                         real-time protection fault and is still out; the protection is starting \
                         again (TAKE refused rt_starting for a moment). Nothing goes on air by \
                         itself: TAKE puts them back"
                        .to_owned(),
                    None => "RT BACK: every graphic was taken out by a real-time protection \
                         fault and is still out; nothing goes on air by itself. TAKE puts them \
                         back (OUT, CLEAN, NORMAL or a show load also clear this alarm)"
                        .to_owned(),
                },
            });
        }
        if let Some(why) = &self.state_not_restored {
            out.push(Alarm {
                code: "state_not_restored",
                severity: "amber",
                message: format!(
                    "the live state was not restored at start ({why}): every graphic started out; TAKE what should be on air"
                ),
            });
        }
        if let Some((_, e)) = &self.state_not_saved {
            out.push(Alarm {
                code: "state_not_saved",
                severity: "amber",
                message: format!(
                    "the live state could not be saved ({e}): a control restart would not restore what is taken"
                ),
            });
        }
        if let Some((_, e)) = &self.state_token_not_cleared {
            out.push(Alarm {
                code: "state_token_not_cleared",
                severity: "red",
                message: format!(
                    "the live state's commit token could not be removed before a change ({e}): a control restart could restore an older state; check the token's directory (RUNBOOK)"
                ),
            });
        }
        if let Some(why) = &self.state_restore_disabled {
            out.push(Alarm {
                code: "state_restore_disabled",
                severity: "amber",
                message: format!(
                    "the live state will not be restored at a control restart ({why}): fix [state] token; saving goes on"
                ),
            });
        }
        if self.gpu.unread() {
            out.push(Alarm {
                code: "gpu_unread",
                severity: "amber",
                message: format!(
                    "GPU clock not readable, so a slow GPU would not be seen{}: {}",
                    if self.gpu.watch.as_ref().is_some_and(|w| w.refuse_take) {
                        "; TAKE is refused until it reads and holds"
                    } else {
                        ""
                    },
                    self.gpu.last_error.as_deref().unwrap_or("no reading")
                ),
            });
        }
        out
    }

    /// Marks every current alarm code seen (UI.md key 24 SEEN).
    pub fn ack_alarms(&mut self, now_ms: u64) {
        let codes: Vec<&'static str> = self.alarms(now_ms).iter().map(|a| a.code).collect();
        self.seen = codes.into_iter().collect();
        self.log(now_ms, "alarms", "alarms seen".to_owned());
    }

    /// Alarms the operator has not acknowledged.
    pub fn unseen_alarms(&self, now_ms: u64) -> usize {
        self.alarms(now_ms)
            .iter()
            .filter(|a| !self.seen.contains(a.code))
            .count()
    }

    /// Drops acknowledgements of alarms that have cleared, so they count
    /// again if they return. Call on every state publication.
    pub fn forget_cleared(&mut self, now_ms: u64) {
        let live: BTreeSet<&'static str> = self.alarms(now_ms).iter().map(|a| a.code).collect();
        self.seen.retain(|c| live.contains(c));
    }

    // ----- JSON views -----------------------------------------------------

    /// One graphic as the API shows it.
    pub fn graphic_json(&self, id: GraphicId) -> Option<Value> {
        let show = self.show.as_ref()?;
        let g = show.graphics.iter().find(|g| g.graphic.id == id)?;
        let taken = self.taken.contains(&id);
        let gate = self.gate_of(id);
        let on_air = self.output == OutputMode::Normal
            && taken
            && matches!(
                gate.map(|g| g.state),
                Some(GateState::On | GateState::FadingIn { .. } | GateState::FadingOut { .. })
            );
        Some(json!({
            "id": id.0,
            "name": g.name,
            "source": g.source.to_string_lossy(),
            "plane": match g.graphic.plane {
                notele_core::scene::Plane::UnderForeground => "under_foreground",
                notele_core::scene::Plane::OverAll => "over_all",
            },
            "shape": match &g.graphic.shape {
                notele_core::scene::Shape::Stripe { .. } => "stripe",
                notele_core::scene::Shape::Area { .. } => "area",
                notele_core::scene::Shape::Arc { .. } => "arc",
                notele_core::scene::Shape::Outline { .. } => "outline",
            },
            "take_fade_frames": g.graphic.take_fade_frames,
            "taken": taken,
            "on_air": on_air,
            "tally": if self.output == OutputMode::Clean {
                "clean"
            } else if !taken {
                "out"
            } else if on_air {
                "on_air"
            } else {
                "held"
            },
            "gate": gate_json(gate, self.output),
        }))
    }

    pub fn graphics_json(&self) -> Value {
        match &self.show {
            Some(show) => Value::Array(
                show.graphics
                    .iter()
                    .filter_map(|g| self.graphic_json(g.graphic.id))
                    .collect(),
            ),
            None => Value::Array(Vec::new()),
        }
    }

    pub fn show_json(&self) -> Value {
        match &self.show {
            None => Value::Null,
            Some(s) => json!({
                "name": s.name,
                "path": s.path.to_string_lossy(),
                "sport": s.sport.id(),
                "sport_name": s.sport.name(),
                "preset": s.preset,
                "wrong_limit_m": s.sport.wrong_limit_m(),
                "graphics": s.graphics.len(),
                "images": s.images.iter().map(|im| json!({
                    "id": im.id.0,
                    "path": im.path.to_string_lossy(),
                    "sha256": notele_core::hash::hex(&im.sha256),
                    "width": im.width,
                    "height": im.height,
                })).collect::<Vec<_>>(),
            }),
        }
    }

    pub fn output_json(&self) -> Value {
        let s = self.vcore.status.as_ref();
        json!({
            "mode": self.output.as_str(),
            "mix_enabled": s.map(|s| s.mix_enabled),
            "latency_frames": s.map(|s| s.latency_frames),
            "revision": self.revision,
        })
    }

    pub fn channel_json(&self, now_ms: u64) -> Value {
        let s = self.vcore.status.as_ref();
        json!({
            "id": 1,
            "video_core": {
                "connected": self.vcore.connected,
                "run": s.map(|s| s.run),
                "state": s.map(|s| s.state),
                "latency_frames": s.map(|s| s.latency_frames),
                "mix_enabled": s.map(|s| s.mix_enabled),
                "input": s.map(|s| input_word(s.input_signal)),
                "last_frame_plus_1": s.map(|s| s.last_frame_plus_1),
                "counters": s.map(|s| s.counters.to_vec()),
                "age_ms": s.map(|_| now_ms.saturating_sub(self.vcore.at_ms)),
                "last_error": self.vcore.last_error,
            },
            "render": {
                "connected": self.render.connected,
                "scene_revision": self.render.report.as_ref().map(|r| r.scene_revision),
                "frame": self.render.report.as_ref().map(|r| r.frame.0),
                "age_ms": self.render.report.as_ref().map(|_| now_ms.saturating_sub(self.render.at_ms)),
                "frames": self.render.health.back().map(|(_, h)| json!({
                    "taken": h.frames_taken,
                    "not_taken": h.frames_not_taken,
                    "committed": h.frames_committed,
                    "late": h.frames_late,
                    "degraded": h.frames_degraded,
                    "degraded_entries": h.degraded_entries,
                })),
                "missed_pct": self.render.missed_pct().map(|(p, _)| round1(p)),
                "missed_window_s": MISSED_WINDOW.as_secs(),
            },
            "gpu": self.gpu_json(now_ms),
            "rt": self.rt_json(),
            "thresholds": thresholds_json(&self.thresholds()),
            "graphics": self.graphics_json(),
        })
    }

    /// `channel.rt` (D-075).
    pub fn rt_json(&self) -> Value {
        json!({
            "state": self.rt.state(),
            "required": self.rt.required(),
            "take_block": self.rt.take_block(),
            "took_out_at": self.rt_took_out,
            "core": self.rt.core.as_ref().map(rt_report_json),
            "render": self.rt.render.as_ref().map(rt_report_json),
        })
    }

    /// Why the GPU watch holds TAKE back now, as the 409 code TAKE would
    /// get (`gpu_slow`, `gpu_settling`, `gpu_unread`); `None` = it does not.
    pub fn gpu_take_block(&self) -> Option<&'static str> {
        if self.gpu.refuses_take() {
            return Some("gpu_slow");
        }
        self.gpu.not_ready().map(|why| match why {
            NotReady::Unread => "gpu_unread",
            NotReady::RenderDown | NotReady::Settling { .. } => "gpu_settling",
        })
    }

    /// The GPU clock watch (card t_18ac951a); `null` when not configured.
    pub fn gpu_json(&self, now_ms: u64) -> Value {
        let Some(w) = &self.gpu.watch else {
            return Value::Null;
        };
        let s = self.gpu.last.as_ref();
        json!({
            "min_mem_clock_mhz": w.min_mem_clock_mhz,
            "refuse_take": w.refuse_take,
            "settle_ms": w.settle.as_millis() as u64,
            "slow": self.gpu.slow(),
            "held_ms": self.gpu.held_ms(),
            "take_ready": self.gpu_take_block().is_none(),
            "take_block": self.gpu_take_block(),
            "mem_clock_mhz": s.map(|s| s.mem_clock_mhz),
            "max_mem_clock_mhz": s.and_then(|s| s.max_mem_clock_mhz),
            "gr_clock_mhz": s.and_then(|s| s.gr_clock_mhz),
            "pstate": s.map(|s| s.pstate.clone()),
            "power_w": s.and_then(|s| s.power_w),
            "util_pct": s.and_then(|s| s.util_pct),
            "age_ms": s.map(|_| now_ms.saturating_sub(self.gpu.at_ms)),
            "last_error": self.gpu.last_error,
        })
    }

    pub fn alarms_json(&self, now_ms: u64) -> Value {
        let alarms = self.alarms(now_ms);
        json!({
            "count": alarms.len(),
            "unseen": alarms.iter().filter(|a| !self.seen.contains(a.code)).count(),
            "alarms": alarms.iter().map(|a| json!({
                "code": a.code,
                "severity": a.severity,
                "message": a.message,
                "seen": self.seen.contains(a.code),
            })).collect::<Vec<_>>(),
        })
    }

    pub fn events_json(&self, since_seq: u64) -> Value {
        Value::Array(
            self.events
                .iter()
                .filter(|e| e.seq > since_seq)
                .map(event_json)
                .collect(),
        )
    }

    /// The whole state: what `GET /state` and the `state` event carry.
    pub fn state_json(&self, now_ms: u64) -> Value {
        json!({
            "revision": self.revision,
            "uptime_ms": now_ms.saturating_sub(self.started_ms),
            "output": self.output_json(),
            "show": self.show_json(),
            "graphics": self.graphics_json(),
            "channel": self.channel_json(now_ms),
            "alarms": self.alarms_json(now_ms),
        })
    }

    pub fn health_json(&self, now_ms: u64) -> Value {
        let alarms = self.alarms(now_ms);
        let red = alarms.iter().filter(|a| a.severity == "red").count();
        json!({
            "status": if red > 0 { "alarm" } else { "ok" },
            "revision": self.revision,
            "uptime_ms": now_ms.saturating_sub(self.started_ms),
            "output": self.output.as_str(),
            "show": self.show.as_ref().map(|s| s.name.clone()),
            "taken": self.taken.len(),
            "video_core_connected": self.vcore.connected,
            "render_connected": self.render.connected,
            "alarms": alarms.len(),
            "alarms_red": red,
            "alarms_unseen": alarms.iter().filter(|a| !self.seen.contains(a.code)).count(),
            "render_missed_pct": self.render.missed_pct().map(|(p, _)| round1(p)),
            "gpu_mem_clock_mhz": self.gpu.watch.as_ref().and(self.gpu.last.as_ref()).map(|s| s.mem_clock_mhz),
            "gpu_slow": self.gpu.slow(),
            "gpu_take_block": self.gpu_take_block(),
            "rt_state": self.rt.state(),
            "rt_required": self.rt.required(),
            "rt_take_block": self.rt.take_block(),
            // P1/P2 of the approved D-075 operator design (D-079): the
            // take-out latch, and each process's state and `required`
            // (null = unknown) for the panel's RT key from this one poll.
            "rt_took_out_at": self.rt_took_out,
            "rt_core": self.rt.core.as_ref().map(|r| r.state.as_str()),
            "rt_core_required": self.rt.core.as_ref().map(|r| r.required),
            "rt_render": self.rt.render.as_ref().map(|r| r.state.as_str()),
            "rt_render_required": self.rt.render.as_ref().map(|r| r.required),
        })
    }

    /// Prometheus text exposition (`GET /metrics`).
    pub fn metrics_text(&self, now_ms: u64) -> String {
        let mut s = String::new();
        let alarms = self.alarms(now_ms);
        s.push_str(&format!("notele_control_revision {}\n", self.revision));
        s.push_str(&format!(
            "notele_control_output_clean {}\n",
            u8::from(self.output == OutputMode::Clean)
        ));
        s.push_str(&format!(
            "notele_control_graphics_taken {}\n",
            self.taken.len()
        ));
        s.push_str(&format!("notele_control_alarms {}\n", alarms.len()));
        s.push_str(&format!(
            "notele_control_vcore_connected {}\n",
            u8::from(self.vcore.connected)
        ));
        s.push_str(&format!(
            "notele_control_render_connected {}\n",
            u8::from(self.render.connected)
        ));
        if let Some(v) = &self.vcore.status {
            s.push_str(&format!(
                "notele_vcore_latency_frames {}\n",
                v.latency_frames
            ));
            s.push_str(&format!(
                "notele_vcore_mix_enabled {}\n",
                u8::from(v.mix_enabled)
            ));
            s.push_str(&format!("notele_vcore_input_signal {}\n", v.input_signal));
            s.push_str(&format!(
                "notele_vcore_last_frame_plus_1 {}\n",
                v.last_frame_plus_1
            ));
            for (i, c) in v.counters.iter().enumerate() {
                s.push_str(&format!("notele_vcore_counter{{index=\"{i}\"}} {c}\n"));
            }
        }
        if let Some((_, h)) = self.render.health.back() {
            s.push_str(&format!("notele_render_frames_taken {}\n", h.frames_taken));
            s.push_str(&format!(
                "notele_render_frames_not_taken {}\n",
                h.frames_not_taken
            ));
            s.push_str(&format!(
                "notele_render_frames_committed {}\n",
                h.frames_committed
            ));
            s.push_str(&format!(
                "notele_render_frames_degraded {}\n",
                h.frames_degraded
            ));
            s.push_str(&format!("notele_render_frames_late {}\n", h.frames_late));
        }
        if let Some((p, _)) = self.render.missed_pct() {
            s.push_str(&format!("notele_render_missed_pct {}\n", round1(p)));
        }
        s.push_str(&format!("notele_rt_state {}\n", self.rt.state_code()));
        s.push_str(&format!(
            "notele_rt_take_blocked {}\n",
            u8::from(self.rt.take_block().is_some())
        ));
        s.push_str(&format!(
            "notele_rt_took_out {}\n",
            u8::from(self.rt_took_out.is_some())
        ));
        for (who, r) in [("core", &self.rt.core), ("render", &self.rt.render)] {
            if let Some(r) = r {
                let code = match r.state {
                    RtState::Off => 1,
                    RtState::Starting => 2,
                    RtState::Complete => 3,
                    RtState::Incomplete => 4,
                };
                s.push_str(&format!(
                    "notele_rt_process_state{{process=\"{who}\"}} {code}\n"
                ));
                s.push_str(&format!(
                    "notele_rt_required{{process=\"{who}\"}} {}\n",
                    u8::from(r.required)
                ));
                s.push_str(&format!("notele_rt_xcpu{{process=\"{who}\"}} {}\n", r.xcpu));
                s.push_str(&format!(
                    "notele_rt_transitions{{process=\"{who}\"}} {}\n",
                    r.transitions
                ));
            }
        }
        if self.gpu.watch.is_some() {
            s.push_str(&format!("notele_gpu_slow {}\n", u8::from(self.gpu.slow())));
            s.push_str(&format!(
                "notele_gpu_take_ready {}\n",
                u8::from(self.gpu_take_block().is_none())
            ));
            if let Some(g) = &self.gpu.last {
                s.push_str(&format!("notele_gpu_mem_clock_mhz {}\n", g.mem_clock_mhz));
            }
        }
        s
    }
}

/// One RT report as `channel.rt.core` / `.render` show it.
pub fn rt_report_json(r: &RtReport) -> Value {
    json!({
        "policy": r.policy.as_str(),
        "required": r.required,
        "state": r.state.as_str(),
        "threads": r.threads.iter().map(|t| json!({
            "name": t.name,
            "tid": t.tid,
            "want": t.want,
            "outcome": t.outcome.as_str(),
            "detail": t.detail,
        })).collect::<Vec<_>>(),
        "xcpu": r.xcpu,
        "transitions": r.transitions,
    })
}

/// One decimal, for percentages in JSON.
fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

pub fn event_json(e: &Event) -> Value {
    json!({
        "seq": e.seq,
        "at_ms": e.at_ms,
        "kind": e.kind,
        "message": e.message,
    })
}

pub fn input_word(signal: u8) -> &'static str {
    match signal {
        0 => "valid",
        1 => "no_signal",
        _ => "wrong_format",
    }
}

/// The operator wording of a gate state (UI.md §11).
pub fn gate_word(g: &GateState) -> String {
    match g {
        GateState::Off { good_frames } => format!("off (steady {good_frames} frames)"),
        GateState::FadingIn { step } => format!("fading in (step {step})"),
        GateState::On => "on".to_owned(),
        GateState::FadingOut { step } => format!("fading out (step {step})"),
        GateState::Cut { reason } => format!("cut: {}", cut_word(*reason)),
    }
}

pub fn cut_word(r: CutReason) -> &'static str {
    match r {
        CutReason::ErrorTooLarge => "error too large",
        CutReason::IdentityUncertain => "identity uncertain",
        CutReason::VerifierFailed => "verifier failed",
        CutReason::PredictionTooLong => "prediction too long",
        CutReason::NoPose => "no pose",
        CutReason::InputLost => "input lost",
        CutReason::Emergency => "emergency clean",
        CutReason::CameraMoved => "camera moved",
        CutReason::NotRegistered => "not registered",
    }
}

fn gate_json(g: Option<&GraphicGate>, output: OutputMode) -> Value {
    let Some(g) = g else {
        return json!({ "state": "unknown", "word": if output == OutputMode::Clean {
            "Cut · emergency clean"
        } else {
            "unknown (render not reporting)"
        } });
    };
    let (state, detail): (&str, Value) = match g.state {
        GateState::Off { good_frames } => ("off", json!({ "good_frames": good_frames })),
        GateState::FadingIn { step } => ("fading_in", json!({ "step": step })),
        GateState::On => ("on", Value::Null),
        GateState::FadingOut { step } => ("fading_out", json!({ "step": step })),
        GateState::Cut { reason } => ("cut", json!({ "reason": cut_code(reason) })),
    };
    json!({
        "state": state,
        "detail": detail,
        "word": gate_word(&g.state),
        "image": match g.image {
            ImageLoad::NoImage => Value::Null,
            ImageLoad::Loading => json!("loading"),
            ImageLoad::Loaded => json!("loaded"),
            ImageLoad::Refused => json!("refused"),
        },
        "confidence": g.confidence.as_ref().map(|c| json!({
            "frame": c.frame.0,
            "e95_m": c.e95_m,
            "identity_p": c.identity_p,
            "verifier": c.verifier,
        })),
    })
}

pub fn cut_code(r: CutReason) -> &'static str {
    match r {
        CutReason::ErrorTooLarge => "error_too_large",
        CutReason::IdentityUncertain => "identity_uncertain",
        CutReason::VerifierFailed => "verifier_failed",
        CutReason::PredictionTooLong => "prediction_too_long",
        CutReason::NoPose => "no_pose",
        CutReason::InputLost => "input_lost",
        CutReason::Emergency => "emergency",
        CutReason::CameraMoved => "camera_moved",
        CutReason::NotRegistered => "not_registered",
    }
}

pub fn thresholds_json(t: &GateThresholds) -> Value {
    json!({
        "show_e95_m": t.show_e95_m,
        "fade_e95_m": t.fade_e95_m,
        "cut_e95_m": t.cut_e95_m,
        "min_identity_p": t.min_identity_p,
        "min_verifier": t.min_verifier,
        "unverified_e95_m": t.unverified_e95_m,
        "reshow_frames": t.reshow_frames,
        "fade_in_frames": t.fade_in_frames,
        "fade_out_frames": t.fade_out_frames,
        "max_prediction_frames": t.max_prediction_frames,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn every_cut_reason_has_its_word_and_code() {
        // The control page's words and the API's codes, one per reason
        // (D-083 (j) added not registered).
        let all = [
            (
                CutReason::ErrorTooLarge,
                "error too large",
                "error_too_large",
            ),
            (
                CutReason::IdentityUncertain,
                "identity uncertain",
                "identity_uncertain",
            ),
            (
                CutReason::VerifierFailed,
                "verifier failed",
                "verifier_failed",
            ),
            (
                CutReason::PredictionTooLong,
                "prediction too long",
                "prediction_too_long",
            ),
            (CutReason::NoPose, "no pose", "no_pose"),
            (CutReason::InputLost, "input lost", "input_lost"),
            (CutReason::Emergency, "emergency clean", "emergency"),
            (CutReason::CameraMoved, "camera moved", "camera_moved"),
            (CutReason::NotRegistered, "not registered", "not_registered"),
        ];
        for (r, word, code) in all {
            assert_eq!(cut_word(r), word, "{r:?}");
            assert_eq!(cut_code(r), code, "{r:?}");
        }
        assert_eq!(
            gate_word(&GateState::Cut {
                reason: CutReason::NotRegistered
            }),
            "cut: not registered"
        );
    }
    use crate::show::ShowGraphic;
    use notele_core::scene::{Anchor, Plane, Rgb709, Shape, Style};
    use notele_core::sport::{LoadOptions, SportDefinition};
    use notele_core::time::FrameId;
    use notele_ipc::status::STATUS_COUNTERS;
    use std::path::PathBuf;

    const SPORT: &str = "format = \"notele-sport\"\nschema_version = 1\nid = \"t\"\nname = \"T\"\n[[source]]\nid = \"book\"\nedition = \"2026\"\n[units]\nft = 0.3048\n[frame]\nextent = { x_min = \"-50 ft\", x_max = \"50 ft\", y_min = \"-25 ft\", y_max = \"25 ft\" }\n";

    pub(crate) fn sport() -> SportDefinition {
        match SportDefinition::from_toml_str_with("t.toml", SPORT, &LoadOptions::default()) {
            Ok(s) => s,
            Err(e) => panic!("test sport: {e}"),
        }
    }

    fn graphic(id: u32) -> Graphic {
        Graphic {
            wrong_limit_m: None,
            id: GraphicId(id),
            anchor: Anchor::Field {
                surface: notele_core::field::SurfaceRef::Ground,
                origin: notele_core::geometry::SurfacePoint::new(0.0, 0.0),
                heading_rad: 0.0,
            },
            plane: Plane::UnderForeground,
            shape: Shape::Area {
                vertices: Vec::new(),
                image: None,
            },
            style: Style {
                colour: Rgb709 {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                },
                opacity: 1.0,
                texture_through: 0.0,
                edge_px: 1.0,
            },
            taken: false,
            take_fade_frames: 10,
        }
    }

    pub(crate) fn show() -> LoadedShow {
        let sport = sport();
        LoadedShow {
            name: "Test".into(),
            path: PathBuf::from("/shows/test.toml"),
            thresholds: sport.gate_thresholds(),
            sport,
            preset: None,
            graphics: vec![
                ShowGraphic {
                    graphic: graphic(1001),
                    name: "logo".into(),
                    source: PathBuf::from("g.toml"),
                },
                ShowGraphic {
                    graphic: graphic(1002),
                    name: "stripe".into(),
                    source: PathBuf::from("g.toml"),
                },
            ],
            images: Vec::new(),
            digest: [7; 32],
        }
    }

    fn vstatus(mix: bool, input: u8) -> VcoreStatus {
        VcoreStatus {
            run: 1,
            state: 2,
            latency_frames: 4,
            mix_enabled: mix,
            input_signal: input,
            last_frame_plus_1: 100,
            counters: [0; STATUS_COUNTERS],
        }
    }

    fn report(rev: u64, states: &[(u32, GateState)]) -> GateReport {
        GateReport {
            scene_revision: rev,
            frame: FrameId(10),
            graphics: states
                .iter()
                .map(|(id, s)| GraphicGate {
                    id: GraphicId(*id),
                    state: *s,
                    confidence: None,
                    image: ImageLoad::NoImage,
                })
                .collect(),
        }
    }

    #[test]
    fn take_out_clean_normal_and_revisions() {
        let mut c = Control::new(0);
        assert_eq!(c.revision(), 1);
        assert_eq!(c.take(1, None, None), Err(Refusal::NoShow));
        c.load_show(2, show(), None).unwrap();
        assert_eq!(c.revision(), 2);
        // if_revision guards.
        assert_eq!(
            c.take(3, None, Some(1)),
            Err(Refusal::Revision {
                expected: 1,
                current: 2
            })
        );
        assert_eq!(c.take(3, Some(GraphicId(1001)), Some(2)), Ok(true));
        assert_eq!(c.revision(), 3);
        // Idempotent: same again changes nothing and keeps the revision.
        assert_eq!(c.take(4, Some(GraphicId(1001)), None), Ok(false));
        assert_eq!(c.revision(), 3);
        assert!(c.snapshot().graphics[0].taken);
        assert!(!c.snapshot().graphics[1].taken);
        assert_eq!(c.take(5, None, None), Ok(true));
        assert_eq!(c.taken().len(), 2);
        assert_eq!(c.resolve_graphic("stripe"), Ok(GraphicId(1002)));
        assert_eq!(c.resolve_graphic("1001"), Ok(GraphicId(1001)));
        assert_eq!(
            c.resolve_graphic("nope"),
            Err(Refusal::NoGraphic("nope".into()))
        );
        assert_eq!(
            c.take(6, Some(GraphicId(5)), None),
            Err(Refusal::NoGraphic("5".into()))
        );
        // Toggle.
        assert_eq!(c.toggle(7, GraphicId(1002), None), Ok(true));
        assert!(!c.taken().contains(&GraphicId(1002)));
        // Clean: everything out, mode clean, TAKE refused, OUT allowed.
        let rev = c.revision();
        assert!(c.clean(8));
        assert_eq!(c.output(), OutputMode::Clean);
        assert!(c.taken().is_empty());
        assert_eq!(c.revision(), rev + 1);
        assert!(!c.clean(9)); // idempotent
        assert_eq!(c.take(10, None, None), Err(Refusal::CleanOn));
        assert_eq!(c.out(10, None, None), Ok(false));
        assert!(c.snapshot().graphics.iter().all(|g| !g.taken));
        // Normal: mix back, graphics still out.
        assert_eq!(c.normal(11, None), Ok(true));
        assert_eq!(c.normal(11, None), Ok(false));
        assert!(c.taken().is_empty());
        assert_eq!(c.take(12, None, None), Ok(true));
        // Loading a show takes everything out.
        c.load_show(13, show(), None).unwrap();
        assert!(c.taken().is_empty());
        let kinds: Vec<&str> = c.events().iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            [
                "show", "take", "take", "out", "clean", "normal", "take", "show"
            ]
        );
    }

    #[test]
    fn gpu_slow_refuses_take_and_raises_alarms() {
        use crate::gpu::{GpuSample, GpuSampler, GpuWatch};
        let mut c = Control::new(0);
        c.note_vcore(1, Some(vstatus(true, 0)));
        c.load_show(2, show(), None).unwrap();
        c.note_render_connected(3, true);
        c.note_gate_report(3, report(c.revision(), &[(1001, GateState::On)]));
        let codes = |c: &Control, now: u64| -> Vec<&'static str> {
            c.alarms(now).iter().map(|a| a.code).collect()
        };
        let at = |mhz: u32| {
            Ok(GpuSample {
                mem_clock_mhz: mhz,
                max_mem_clock_mhz: Some(6501),
                gr_clock_mhz: Some(1500),
                pstate: if mhz >= 6000 { "P0" } else { "P5" }.to_owned(),
                power_w: Some(20.0),
                util_pct: Some(4),
            })
        };
        // No watch: a slow reading changes nothing.
        c.note_gpu(4, at(810));
        c.note_gpu(5, at(810));
        assert!(codes(&c, 5).is_empty());
        assert_eq!(c.gpu_json(5), Value::Null);
        c.set_gpu_watch(Some(GpuWatch {
            sampler: GpuSampler::External,
            min_mem_clock_mhz: 6000,
            refuse_take: true,
            period: Duration::from_secs(2),
            settle: Duration::from_secs(10),
        }));
        c.note_gpu(6, at(810));
        assert!(codes(&c, 6).is_empty(), "one reading is not enough");
        c.note_gpu(8, at(810));
        assert_eq!(codes(&c, 8), ["gpu_slow"]);
        let a = &c.alarms(8)[0];
        assert_eq!(a.severity, "red");
        assert!(a.message.contains("810 MHz"), "{}", a.message);
        assert!(a.message.contains("6000 MHz"), "{}", a.message);
        assert!(a.message.contains("gpu-keepalive"), "{}", a.message);
        assert!(
            a.message.contains("held at or above it for 10 s"),
            "{}",
            a.message
        );
        assert_eq!(c.health_json(8)["status"], "alarm");
        assert_eq!(c.health_json(8)["gpu_mem_clock_mhz"], 810);
        assert_eq!(c.health_json(8)["gpu_slow"], true);
        assert_eq!(c.health_json(8)["gpu_take_block"], "gpu_slow");
        assert_eq!(c.gpu_json(8)["pstate"], "P5");
        assert_eq!(c.gpu_json(8)["take_ready"], false);
        assert!(c.metrics_text(8).contains("notele_gpu_slow 1\n"));
        assert!(c.metrics_text(8).contains("notele_gpu_take_ready 0\n"));
        // TAKE refused, naming the clock; OUT and CLEAN never are.
        let rev = c.revision();
        let e = c.take(9, Some(GraphicId(1001)), None).unwrap_err();
        assert_eq!(e.code(), "gpu_slow");
        assert_eq!(e.status(), 409);
        assert!(e.message().contains("TAKE refused"), "{}", e.message());
        assert_eq!(c.revision(), rev);
        assert!(c.taken().is_empty());
        assert!(
            c.events()
                .iter()
                .any(|e| e.kind == "gpu" && e.message.contains("GPU slow"))
        );
        // The clock comes back: the alarm clears at once, but TAKE waits
        // until the clock has held for settle (10 s, two readings).
        c.note_gpu(1_000, at(6500));
        assert!(codes(&c, 1_000).is_empty());
        let e = c.take(1_001, Some(GraphicId(1001)), None).unwrap_err();
        assert_eq!(e.code(), "gpu_settling");
        assert_eq!(e.status(), 409);
        assert!(e.message().contains("6500 MHz"), "{}", e.message());
        assert!(e.message().contains("of the 10 s"), "{}", e.message());
        assert_eq!(c.health_json(1_001)["gpu_take_block"], "gpu_settling");
        for t in (3_000..=11_000).step_by(2_000) {
            c.note_gpu(t, at(6500));
        }
        assert_eq!(c.gpu_json(11_000)["take_ready"], false);
        c.note_gpu(13_000, at(6500));
        assert_eq!(c.gpu_json(13_000)["take_ready"], true);
        assert_eq!(c.gpu_json(13_000)["held_ms"], 12_000);
        assert_eq!(c.health_json(13_000)["gpu_take_block"], Value::Null);
        assert!(
            c.events()
                .iter()
                .any(|e| e.kind == "gpu" && e.message.contains("TAKE allowed"))
        );
        assert!(c.take(13_001, Some(GraphicId(1001)), None).unwrap());
        c.note_gate_report(13_001, report(c.revision(), &[(1001, GateState::On)]));
        // Slow again with the graphic taken: re-TAKE of a taken graphic is
        // not refused (it changes nothing), OUT works.
        c.note_gpu(15_000, at(810));
        c.note_gpu(17_000, at(810));
        assert_eq!(c.take(17_001, Some(GraphicId(1001)), None), Ok(false));
        assert!(c.out(17_002, Some(GraphicId(1001)), None).unwrap());
        // refuse_take = false: alarm only.
        c.set_gpu_watch(Some(GpuWatch {
            sampler: GpuSampler::External,
            min_mem_clock_mhz: 6000,
            refuse_take: false,
            period: Duration::from_secs(2),
            settle: Duration::from_secs(10),
        }));
        c.note_gpu(19_000, at(810));
        c.note_gpu(21_000, at(810));
        c.note_vcore(21_000, Some(vstatus(true, 0)));
        c.note_gate_report(21_000, report(c.revision(), &[(1001, GateState::On)]));
        assert_eq!(codes(&c, 21_000), ["gpu_slow"]);
        assert!(c.take(21_001, Some(GraphicId(1001)), None).unwrap());
        assert!(c.out(21_002, Some(GraphicId(1001)), None).unwrap());
        // Unreadable: amber gpu_unread after three failures; TAKE refused
        // with gpu_unread while refuse_take.
        c.set_gpu_watch(Some(GpuWatch {
            sampler: GpuSampler::External,
            min_mem_clock_mhz: 6000,
            refuse_take: true,
            period: Duration::from_secs(2),
            settle: Duration::from_secs(10),
        }));
        for t in [23_000, 25_000, 27_000] {
            c.note_gpu(t, Err("nvidia-smi: cannot start: not found".into()));
        }
        assert!(codes(&c, 27_000).contains(&"gpu_unread"));
        let e = c.take(27_001, Some(GraphicId(1001)), None).unwrap_err();
        assert_eq!(e.code(), "gpu_unread");
        assert!(e.message().contains("cannot start"), "{}", e.message());
    }

    /// Review r1 of card t_18ac951a, item 1: on the first-use workstation
    /// TAKE 4 s after start answered 200 on the driver's start-up P0 and
    /// the clock then fell to 810 MHz with the graphic taken. TAKE at
    /// render connect + 4 s with two P0 readings must be refused. (Fails on
    /// 118897d: there the TAKE succeeds.)
    #[test]
    fn startup_p0_take_is_refused() {
        use crate::gpu::{GpuSample, GpuSampler, GpuWatch};
        let at = |mhz: u32| {
            Ok(GpuSample {
                mem_clock_mhz: mhz,
                max_mem_clock_mhz: Some(6501),
                gr_clock_mhz: Some(1500),
                pstate: if mhz >= 6000 { "P0" } else { "P5" }.to_owned(),
                power_w: Some(38.0),
                util_pct: Some(4),
            })
        };
        let mut c = Control::new(0);
        c.set_gpu_watch(Some(GpuWatch {
            sampler: GpuSampler::External,
            min_mem_clock_mhz: 6000,
            refuse_take: true,
            period: Duration::from_secs(2),
            settle: Duration::from_secs(10),
        }));
        c.note_vcore(1, Some(vstatus(true, 0)));
        c.load_show(2, show(), None).unwrap();
        c.note_render_connected(3_000, true);
        c.note_gate_report(3_000, report(c.revision(), &[(1001, GateState::On)]));
        c.note_gpu(5_000, at(6500));
        c.note_gpu(7_000, at(6500));
        let e = c.take(7_000, Some(GraphicId(1001)), None).unwrap_err();
        assert_eq!(e.code(), "gpu_settling");
        assert_eq!(e.status(), 409);
        assert!(e.message().contains("6500 MHz"), "{}", e.message());
        assert!(e.message().contains("10 s"), "{}", e.message());
        assert!(c.taken().is_empty());
        // What followed on the box: 810 MHz, gpu_slow, still refused.
        c.note_gpu(9_000, at(810));
        c.note_gpu(11_000, at(810));
        assert_eq!(
            c.take(11_001, Some(GraphicId(1001)), None)
                .unwrap_err()
                .code(),
            "gpu_slow"
        );
        // With the clock held (keep-alive) TAKE opens at the second reading
        // at least 10 s into the run.
        for t in (13_000..=23_000).step_by(2_000) {
            c.note_gpu(t, at(6500));
        }
        assert_eq!(
            c.take(23_001, Some(GraphicId(1001)), None)
                .unwrap_err()
                .code(),
            "gpu_settling"
        );
        c.note_gpu(25_000, at(6500));
        assert!(c.take(25_001, Some(GraphicId(1001)), None).unwrap());
        assert!(c.out(25_002, Some(GraphicId(1001)), None).unwrap());
        // Without the render TAKE is refused too, and a reconnection starts
        // the window again.
        c.note_render_connected(26_000, false);
        c.note_gpu(26_500, at(6500));
        let e = c.take(26_600, Some(GraphicId(1001)), None).unwrap_err();
        assert_eq!(e.code(), "gpu_settling");
        assert!(
            e.message().contains("render is not connected"),
            "{}",
            e.message()
        );
        c.note_render_connected(27_000, true);
        c.note_gpu(27_000, at(6500));
        c.note_gpu(29_000, at(6500));
        assert_eq!(
            c.take(29_001, Some(GraphicId(1001)), None)
                .unwrap_err()
                .code(),
            "gpu_settling"
        );
    }

    #[test]
    fn render_missed_rate_over_the_window() {
        let mut c = Control::new(0);
        c.note_vcore(1, Some(vstatus(true, 0)));
        c.load_show(2, show(), None).unwrap();
        c.note_render_connected(3, true);
        c.note_gate_report(3, report(c.revision(), &[(1001, GateState::On)]));
        // Every taken frame either published in time or degraded.
        let h = |taken: u64, degraded: u64| RenderHealth {
            frames_taken: taken,
            frames_not_taken: 0,
            frames_committed: taken - degraded,
            frames_late: 0,
            frames_degraded: degraded,
            degraded_entries: degraded / 60,
        };
        // Healthy for 20 s at 60 frames/s, 0.5 % degraded: no rate for the
        // first 2 s, then no alarm.
        let mut taken = 0;
        let mut deg = 0;
        for i in 0..200u64 {
            taken += 6;
            if i % 33 == 0 {
                deg += 1;
            }
            c.note_render_health(1_000 + i * 100, h(taken, deg));
            c.note_gate_report(
                1_000 + i * 100,
                report(c.revision(), &[(1001, GateState::On)]),
            );
            if i == 10 {
                assert!(c.render().missed_pct().is_none());
            }
        }
        let (p, n) = c.render().missed_pct().unwrap();
        assert!(p < 1.0, "{p}");
        assert!((590..=610).contains(&n), "the window is 10 s: {n}");
        let ours = |c: &Control, now: u64| -> Vec<Alarm> {
            c.alarms(now)
                .into_iter()
                .filter(|a| a.code == "render_degraded")
                .collect()
        };
        assert!(ours(&c, 20_900).is_empty());
        // Half of all frames degraded (the slow-clock rate): amber, red once
        // a graphic is taken; the rate is in health and the channel.
        for i in 200..300u64 {
            taken += 6;
            deg += 3;
            c.note_render_health(1_000 + i * 100, h(taken, deg));
            c.note_gate_report(
                1_000 + i * 100,
                report(c.revision(), &[(1001, GateState::On)]),
            );
        }
        let now = 1_000 + 299 * 100;
        let a: Vec<Alarm> = ours(&c, now);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].code, "render_degraded");
        assert_eq!(a[0].severity, "amber");
        assert!(a[0].message.contains("50 %"), "{}", a[0].message);
        assert!(
            a[0].message.contains("without graphics"),
            "{}",
            a[0].message
        );
        assert_eq!(c.health_json(now)["render_missed_pct"], 50.0);
        assert_eq!(c.channel_json(now)["render"]["missed_pct"], 50.0);
        assert_eq!(c.channel_json(now)["render"]["frames"]["degraded"], deg);
        assert_eq!(
            c.channel_json(now)["render"]["frames"]["committed"],
            taken - deg
        );
        assert!(
            c.metrics_text(now)
                .contains("notele_render_missed_pct 50\n")
        );
        c.take(now, Some(GraphicId(1001)), None).unwrap();
        assert_eq!(ours(&c, now)[0].severity, "red");
        // A restarted render (counters go back) starts a new window.
        c.note_render_health(now + 100, h(6, 0));
        assert!(c.render().missed_pct().is_none());
        // A disconnect forgets the counters.
        c.note_render_connected(now + 200, false);
        assert!(c.render().health.is_empty());
    }

    /// Review r1 of card t_18ac951a, item 3: a render that falls behind by
    /// skipping frames (never taken) or by publishing late loses the logo
    /// on those frames without entering degraded; the alarm counts them.
    #[test]
    fn render_missed_rate_counts_not_taken_and_late_frames() {
        let mut c = Control::new(0);
        c.note_vcore(1, Some(vstatus(true, 0)));
        c.load_show(2, show(), None).unwrap();
        c.note_render_connected(3, true);
        c.note_gate_report(3, report(c.revision(), &[(1001, GateState::On)]));
        let missed = |c: &Control| c.render().missed_pct().unwrap();
        let alarmed =
            |c: &Control, now: u64| c.alarms(now).iter().any(|a| a.code == "render_degraded");
        // 10 s at 60 frames/s: the render takes every other frame and
        // publishes each one it takes in time; none degraded, none late.
        for i in 0..=100u64 {
            let h = RenderHealth {
                frames_taken: 3 * i,
                frames_not_taken: 3 * i,
                frames_committed: 3 * i,
                frames_late: 0,
                frames_degraded: 0,
                degraded_entries: 0,
            };
            c.note_render_health(1_000 + i * 100, h);
        }
        let (p, n) = missed(&c);
        assert_eq!(n, 600);
        assert!((p - 50.0).abs() < 0.01, "{p}");
        assert!(alarmed(&c, 11_000));
        // Then every frame taken, a tenth of them late (skipped or
        // committed past the deadline), still none degraded.
        c.note_render_connected(11_000, false);
        c.note_render_connected(11_001, true);
        for i in 0..=100u64 {
            let h = RenderHealth {
                frames_taken: 6 * i,
                frames_not_taken: 0,
                frames_committed: 6 * i - (6 * i) / 10,
                frames_late: (6 * i) / 10,
                frames_degraded: 0,
                degraded_entries: 0,
            };
            c.note_render_health(12_000 + i * 100, h);
        }
        let (p, n) = missed(&c);
        assert_eq!(n, 600);
        assert!((p - 10.0).abs() < 0.01, "{p}");
        assert!(alarmed(&c, 22_000));
        // The old rate (degraded / taken) read 0 % for both windows.
    }

    /// Card t_6b752483: an ordinary TAKE, whose revision the render reports
    /// on its next beat, raises no alarm at any moment; a render that keeps
    /// reporting the old revision past SCENE_APPLY_GRACE still does, and
    /// presses made while it is behind do not push the deadline back.
    #[test]
    fn scene_not_applied_waits_out_the_ordinary_lag_only() {
        let grace = SCENE_APPLY_GRACE.as_millis() as u64;
        let has =
            |c: &Control, now: u64| c.alarms(now).iter().any(|a| a.code == "scene_not_applied");
        let on = |c: &Control| report(c.revision(), &[(1001, GateState::On)]);
        let mut c = Control::new(0);
        c.note_vcore(1, Some(vstatus(true, 0)));
        c.load_show(2, show(), None).unwrap();
        c.note_render_connected(3, true);
        c.note_gate_report(3, on(&c));
        // Clean TAKE / OUT / TAKE, each reported one beat (~127 ms) later;
        // every read in between (the TAKE's own response, event pushes)
        // sees no alarm.
        let mut t = 100;
        for press in 0..3 {
            if press == 1 {
                c.out(t, Some(GraphicId(1001)), None).unwrap();
            } else {
                c.take(t, Some(GraphicId(1001)), None).unwrap();
            }
            for dt in 0..=127 {
                c.note_vcore(t + dt, Some(vstatus(true, 0)));
                assert!(
                    !has(&c, t + dt),
                    "alarm {dt} ms after an ordinary press {press}"
                );
                assert!(c.alarms(t + dt).is_empty(), "{:?}", c.alarms(t + dt));
            }
            c.note_gate_report(t + 127, on(&c));
            assert!(!has(&c, t + 127 + 2 * grace));
            t += 500;
        }
        // A render stuck on the old revision but still reporting: quiet
        // inside the grace, amber from the grace on.
        c.out(t, Some(GraphicId(1001)), None).unwrap();
        let stuck = c.revision() - 1;
        let old = |at_rev: u64| report(at_rev, &[(1001, GateState::On)]);
        c.note_gate_report(t + 100, old(stuck));
        assert!(!has(&c, t + grace - 1));
        // Another press while behind does not restart the clock.
        c.take(t + 300, Some(GraphicId(1001)), None).unwrap();
        c.note_gate_report(t + 400, old(stuck));
        assert!(has(&c, t + grace));
        let a = c.alarms(t + grace);
        let a = a.iter().find(|a| a.code == "scene_not_applied").unwrap();
        assert_eq!(a.severity, "amber");
        assert!(a.message.contains(&format!(
            "revision {stuck} but control is at {}",
            c.revision()
        )));
        // It catches up to the first press only: still behind on the
        // second, which counts from its own press.
        c.note_gate_report(t + grace + 10, old(stuck + 1));
        assert!(!has(&c, t + 300 + grace - 1));
        assert!(has(&c, t + 300 + grace));
        // Caught up: cleared.
        c.note_gate_report(t + 900, on(&c));
        assert!(!has(&c, t + 900));
        // A render that reports a revision control never timed (one left
        // over from before a control restart) is behind from that report.
        t += 2000;
        c.note_gate_report(t, report(c.revision() + 40, &[(1001, GateState::On)]));
        assert!(!has(&c, t + grace - 1));
        c.note_gate_report(t + 200, report(c.revision() + 40, &[(1001, GateState::On)]));
        assert!(has(&c, t + grace));
        // A new connection starts clean: it is sent the current scene.
        c.note_render_connected(t + grace + 1, false);
        c.note_render_connected(t + grace + 2, true);
        c.note_gate_report(
            t + grace + 3,
            report(c.revision() - 1, &[(1001, GateState::On)]),
        );
        assert!(!has(&c, t + 2 * grace + 2));
        assert!(has(&c, t + 2 * grace + 3));
    }

    #[test]
    fn alarms_follow_the_state() {
        let mut c = Control::new(0);
        let codes = |c: &Control, now: u64| -> Vec<&'static str> {
            c.alarms(now).iter().map(|a| a.code).collect()
        };
        assert_eq!(
            codes(&c, 0),
            ["vcore_unreachable", "no_show", "render_unreachable"]
        );
        c.note_vcore(1, Some(vstatus(true, 0)));
        c.load_show(2, show(), None).unwrap();
        c.note_render_connected(3, true);
        c.note_gate_report(
            3,
            report(c.revision(), &[(1001, GateState::Off { good_frames: 0 })]),
        );
        assert!(codes(&c, 3).is_empty());
        // Taken but held. The render has not yet reported the TAKE's
        // revision: inside SCENE_APPLY_GRACE that is the ordinary lag.
        c.take(4, Some(GraphicId(1001)), None).unwrap();
        assert_eq!(codes(&c, 4), ["graphic_held"]);
        assert_eq!(codes(&c, 504), ["scene_not_applied", "graphic_held"]);
        assert!(c.note_gate_report(5, report(c.revision(), &[(1001, GateState::On)])));
        assert!(codes(&c, 5).is_empty());
        assert!(!c.note_gate_report(6, report(c.revision(), &[(1001, GateState::On)])));
        let g = c.graphic_json(GraphicId(1001)).unwrap();
        assert_eq!(g["tally"], "on_air");
        assert_eq!(g["on_air"], true);
        // Stale reports and input loss.
        assert_eq!(codes(&c, 6 + 1010), ["vcore_stale", "render_stale"]);
        c.note_vcore(7, Some(vstatus(true, 1)));
        c.note_gate_report(
            7,
            report(
                c.revision(),
                &[(
                    1001,
                    GateState::Cut {
                        reason: CutReason::InputLost,
                    },
                )],
            ),
        );
        assert_eq!(codes(&c, 7), ["input_no_signal", "graphic_held"]);
        assert_eq!(c.unseen_alarms(7), 2);
        c.ack_alarms(7);
        assert_eq!(c.unseen_alarms(7), 0);
        // A cleared alarm that returns is unseen again.
        c.note_vcore(8, Some(vstatus(true, 0)));
        c.forget_cleared(8);
        c.note_vcore(9, Some(vstatus(true, 1)));
        assert_eq!(c.unseen_alarms(9), 1);
        // Clean on: red alarm; mix disabled in normal mode: amber.
        c.clean(10);
        assert_eq!(codes(&c, 10)[0], "clean_on");
        c.normal(11, None).unwrap();
        c.note_vcore(11, Some(vstatus(false, 0)));
        assert!(codes(&c, 11).contains(&"mix_disabled"));
        // Video core errors.
        c.note_vcore_error(12, "connection refused".into());
        assert!(codes(&c, 12).contains(&"vcore_unreachable"));
        assert!(
            c.alarms(12)[0].message.contains("connection refused")
                || c.alarms(12)
                    .iter()
                    .any(|a| a.message.contains("connection refused"))
        );
        // Render gone: red when something is taken.
        c.note_render_connected(13, false);
        assert!(
            c.alarms(13)
                .iter()
                .any(|a| a.code == "render_unreachable" && a.severity == "amber")
        );
        c.take(14, None, None).unwrap();
        assert!(
            c.alarms(14)
                .iter()
                .any(|a| a.code == "render_unreachable" && a.severity == "red")
        );
        let h = c.health_json(14);
        assert_eq!(h["status"], "alarm");
        assert!(
            c.metrics_text(14)
                .contains("notele_control_graphics_taken 2\n")
        );
    }

    #[test]
    fn a_refused_image_raises_an_alarm_red_when_taken() {
        // SPEC §9.4: the render reports a refused image; control alarms,
        // amber while the graphic is out, red once it is taken, and shows
        // the image state per graphic.
        let mut c = Control::new(0);
        c.note_vcore(1, Some(vstatus(true, 0)));
        c.load_show(2, show(), None).unwrap();
        c.note_render_connected(3, true);
        let with_image = |rev: u64, image: ImageLoad| {
            let mut r = report(rev, &[(1001, GateState::Off { good_frames: 0 })]);
            r.graphics[0].image = image;
            r
        };
        c.note_gate_report(3, with_image(c.revision(), ImageLoad::Loading));
        assert!(c.alarms(3).is_empty());
        assert_eq!(
            c.graphic_json(GraphicId(1001)).unwrap()["gate"]["image"],
            "loading"
        );
        c.note_gate_report(4, with_image(c.revision(), ImageLoad::Refused));
        let a = c.alarms(4);
        assert_eq!(a.len(), 1);
        assert_eq!((a[0].code, a[0].severity), ("image_refused", "amber"));
        assert!(a[0].message.contains("graphic 1001"));
        assert_eq!(
            c.graphic_json(GraphicId(1001)).unwrap()["gate"]["image"],
            "refused"
        );
        c.take(5, Some(GraphicId(1001)), None).unwrap();
        c.note_gate_report(5, with_image(c.revision(), ImageLoad::Refused));
        assert!(
            c.alarms(5)
                .iter()
                .any(|a| a.code == "image_refused" && a.severity == "red")
        );
        c.note_gate_report(6, with_image(c.revision(), ImageLoad::Loaded));
        assert!(!c.alarms(6).iter().any(|a| a.code == "image_refused"));
    }

    #[test]
    fn event_log_is_bounded() {
        let mut c = Control::new(0);
        c.load_show(0, show(), None).unwrap();
        for i in 0..(EVENT_LOG_MAX as u64 * 2) {
            c.take(i, None, None).unwrap();
            c.out(i, None, None).unwrap();
        }
        assert_eq!(c.events().len(), EVENT_LOG_MAX);
        let last = c.events().back().unwrap().seq;
        assert_eq!(c.events_json(last - 1).as_array().unwrap().len(), 1);
    }

    fn rt_report(state: notele_ipc::rtmon::State, required: bool) -> RtReport {
        use notele_ipc::rtmon::{Outcome, Policy, ThreadReport};
        RtReport {
            policy: Policy::Rtkit,
            required,
            state,
            threads: vec![ThreadReport {
                name: "ndir:video".into(),
                tid: 501,
                want: 19,
                outcome: match state {
                    notele_ipc::rtmon::State::Incomplete => Outcome::Refused,
                    notele_ipc::rtmon::State::Starting => Outcome::Pending,
                    _ => Outcome::Granted,
                },
                detail: "rtkit: refused".into(),
            }],
            xcpu: 0,
            transitions: 1,
        }
    }

    fn alarm<'a>(a: &'a [Alarm], code: &str) -> Option<&'a Alarm> {
        a.iter().find(|x| x.code == code)
    }

    /// D-075's go-live posture: a required report incomplete raises the
    /// red alarm, refuses TAKE with 409 rt_incomplete and takes out what
    /// is taken; once complete, TAKE is allowed and the alarm clears.
    #[test]
    fn a_required_incomplete_report_refuses_take_and_takes_out() {
        use notele_ipc::rtmon::State as S;
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        assert_eq!(c.take(2, Some(GraphicId(1001)), None), Ok(true));
        let rev = c.revision();
        assert!(c.note_core_rt(3, Some(rt_report(S::Incomplete, true))));
        assert!(c.taken().is_empty(), "taken out");
        assert_eq!(c.revision(), rev + 1);
        assert!(!c.snapshot().graphics.iter().any(|g| g.taken));
        assert!(
            c.events()
                .iter()
                .any(|e| e.kind == "out" && e.message.contains("real-time protection incomplete")),
            "{:?}",
            c.events()
        );
        let a = c.alarms(4);
        let al = alarm(&a, "rt_incomplete").unwrap();
        assert_eq!(al.severity, "red");
        assert!(
            al.message
                .contains("video core (required): ndir:video refused"),
            "{}",
            al.message
        );
        let e = c.take(5, Some(GraphicId(1001)), None).unwrap_err();
        assert_eq!((e.status(), e.code()), (409, "rt_incomplete"));
        assert!(
            e.message().contains("ndir:video refused"),
            "{}",
            e.message()
        );
        assert_eq!(c.rt_json()["take_block"], "rt_incomplete");
        assert_eq!(c.rt_json()["state"], "incomplete");
        assert_eq!(c.rt_json()["core"]["threads"][0]["outcome"], "refused");
        assert_eq!(c.health_json(5)["rt_take_block"], "rt_incomplete");
        assert_eq!(c.health_json(5)["status"], "alarm");
        assert!(c.metrics_text(5).contains("notele_rt_state 4\n"));
        assert!(
            c.metrics_text(5)
                .contains("notele_rt_process_state{process=\"core\"} 4\n")
        );
        assert_eq!(c.rt().state_code(), 4);
        // OUT and CLEAN are never refused.
        assert_eq!(c.out(6, None, None), Ok(false));
        // Complete again: TAKE allowed (the render still unknown: no gate).
        assert!(!c.note_core_rt(7, Some(rt_report(S::Complete, true))));
        assert!(alarm(&c.alarms(8), "rt_incomplete").is_none());
        assert_eq!(c.take(8, Some(GraphicId(1001)), None), Ok(true));
        assert_eq!(c.rt().state(), "unknown");
        // The render's required report incomplete takes it out again.
        assert!(c.note_render_rt(9, Some(rt_report(S::Incomplete, true))));
        assert!(c.taken().is_empty());
        let a = c.alarms(10);
        assert!(
            alarm(&a, "rt_incomplete")
                .unwrap()
                .message
                .contains("render (required)")
        );
    }

    /// D-079 (P1 of the approved D-075 operator design): an RT take-out
    /// latches the amber alarm `rt_took_out` and `/health rt_took_out_at`.
    /// It survives a refused TAKE and the protection's return (`complete`:
    /// nothing goes back on air by itself), and the next accepted TAKE
    /// clears it and puts the graphics back.
    #[test]
    fn an_rt_take_out_latches_rt_took_out_until_the_next_take() {
        use notele_ipc::rtmon::State as S;
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        // Nothing taken: an RT fault takes nothing out and latches nothing.
        assert!(!c.note_core_rt(2, Some(rt_report(S::Incomplete, true))));
        assert_eq!(c.rt_took_out_at(), None);
        assert_eq!(c.health_json(2)["rt_took_out_at"], Value::Null);
        assert!(alarm(&c.alarms(2), "rt_took_out").is_none());
        c.note_core_rt(3, Some(rt_report(S::Complete, true)));
        assert_eq!(c.take(4, None, None), Ok(true));
        assert!(!c.note_core_rt(4, Some(rt_report(S::Complete, true))));
        assert_eq!(c.rt_took_out_at(), None, "complete takes nothing out");

        // Set on the forced OUT.
        assert!(c.note_core_rt(10, Some(rt_report(S::Incomplete, true))));
        assert!(c.taken().is_empty());
        assert_eq!(c.rt_took_out_at(), Some(10));
        let h = c.health_json(11);
        assert_eq!(h["rt_took_out_at"], 10);
        assert_eq!(h["rt_take_block"], "rt_incomplete");
        assert_eq!(c.rt_json()["took_out_at"], 10);
        assert!(c.metrics_text(11).contains("notele_rt_took_out 1\n"));
        let a = c.alarms(11);
        let al = alarm(&a, "rt_took_out").unwrap();
        assert_eq!(al.severity, "amber");
        assert!(
            al.message.starts_with("RT FAULT TOOK GRAPHICS OUT"),
            "{}",
            al.message
        );
        assert_eq!(alarm(&a, "rt_incomplete").unwrap().severity, "red");
        // A refused TAKE does not clear it.
        let e = c.take(12, None, None).unwrap_err();
        assert_eq!(e.code(), "rt_incomplete");
        assert_eq!(c.rt_took_out_at(), Some(10));
        // A further incomplete report changes nothing (nothing taken).
        assert!(!c.note_core_rt(13, Some(rt_report(S::Incomplete, true))));
        assert_eq!(c.rt_took_out_at(), Some(10));

        // Persists after `complete`: the red alarm clears, the latch stays,
        // nothing went back on air.
        let rev = c.revision();
        assert!(!c.note_core_rt(20, Some(rt_report(S::Complete, true))));
        assert!(c.taken().is_empty(), "nothing returns to air by itself");
        assert_eq!(c.revision(), rev);
        assert_eq!(c.rt_took_out_at(), Some(10));
        let a = c.alarms(21);
        assert!(alarm(&a, "rt_incomplete").is_none());
        let al = alarm(&a, "rt_took_out").unwrap();
        assert_eq!(al.severity, "amber");
        assert!(al.message.starts_with("RT BACK"), "{}", al.message);
        let h = c.health_json(21);
        assert_eq!(h["rt_took_out_at"], 10);
        assert_eq!(h["rt_take_block"], Value::Null);
        assert!(
            c.alarms(21)
                .iter()
                .filter(|a| a.code.starts_with("rt_"))
                .all(|a| a.severity == "amber"),
            "amber only"
        );
        // A restarted core (starting) keeps it too, with its own words.
        c.note_core_rt(22, Some(rt_report(S::Starting, true)));
        let a = c.alarms(22);
        assert!(
            alarm(&a, "rt_took_out")
                .unwrap()
                .message
                .contains("starting again")
        );
        assert_eq!(
            c.take(22, None, None).map_err(|e| e.code()),
            Err("rt_starting")
        );
        assert_eq!(c.rt_took_out_at(), Some(10), "refused: still latched");
        c.note_core_rt(23, Some(rt_report(S::Complete, true)));

        // TAKE is then accepted, puts every graphic back and clears it.
        assert_eq!(c.take(30, None, None), Ok(true));
        assert_eq!(c.taken().len(), 2);
        assert_eq!(c.rt_took_out_at(), None);
        assert_eq!(c.health_json(31)["rt_took_out_at"], Value::Null);
        assert_eq!(c.rt_json()["took_out_at"], Value::Null);
        assert!(alarm(&c.alarms(31), "rt_took_out").is_none());
        assert!(c.metrics_text(31).contains("notele_rt_took_out 0\n"));
    }

    /// D-079 clear rule: the next accepted TAKE, OUT, CLEAN, NORMAL or show
    /// load clears the latch, changed or not, per graphic or all; a refused
    /// one (revision mismatch, RT, no such graphic) does not.
    #[test]
    fn the_rt_took_out_latch_clears_on_every_accepted_press_only() {
        use notele_ipc::rtmon::State as S;
        let latched = || {
            let mut c = Control::new(0);
            c.load_show(1, show(), None).unwrap();
            c.take(2, None, None).unwrap();
            assert!(c.note_core_rt(3, Some(rt_report(S::Incomplete, true))));
            c.note_core_rt(4, Some(rt_report(S::Complete, true)));
            assert_eq!(c.rt_took_out_at(), Some(3));
            c
        };
        type Press = fn(&mut Control) -> bool;
        let clears: [(&str, Press); 7] = [
            ("take all", |c| c.take(5, None, None).is_ok()),
            ("take one", |c| {
                c.take(5, Some(GraphicId(1002)), None).is_ok()
            }),
            ("toggle", |c| c.toggle(5, GraphicId(1001), None).is_ok()),
            ("out all (no change)", |c| c.out(5, None, None) == Ok(false)),
            ("out one (no change)", |c| {
                c.out(5, Some(GraphicId(1001)), None) == Ok(false)
            }),
            ("clean", |c| {
                c.clean(5);
                true
            }),
            ("normal (no change)", |c| c.normal(5, None) == Ok(false)),
        ];
        for (what, press) in clears {
            let mut c = latched();
            assert!(press(&mut c), "{what} accepted");
            assert_eq!(c.rt_took_out_at(), None, "{what} clears");
        }
        let mut c = latched();
        c.load_show(5, show(), None).unwrap();
        assert_eq!(c.rt_took_out_at(), None, "show load clears");
        // NORMAL after CLEAN, through the core's confirmation.
        let mut c = latched();
        let cleans = c.cleans();
        assert_eq!(c.normal_confirmed(5, cleans), Ok(false));
        assert_eq!(c.rt_took_out_at(), None, "confirmed NORMAL clears");

        let keeps: [(&str, Press); 6] = [
            ("take, wrong revision", |c| {
                c.take(5, None, Some(1)).is_err()
            }),
            ("out, wrong revision", |c| c.out(5, None, Some(1)).is_err()),
            ("normal, wrong revision", |c| c.normal(5, Some(1)).is_err()),
            ("show load, wrong revision", |c| {
                c.load_show(5, show(), Some(1)).is_err()
            }),
            ("take, no such graphic", |c| {
                c.take(5, Some(GraphicId(9)), None).is_err()
            }),
            ("normal superseded by a clean", |c| {
                // A CLEAN pressed while this NORMAL waited for the core:
                // `cleans` moved, so the NORMAL is refused (the CLEAN
                // itself is a press and clears, so the count is moved by
                // hand here to isolate the refused NORMAL).
                let cleans = c.cleans().wrapping_sub(1);
                c.normal_confirmed(8, cleans).is_err()
            }),
        ];
        for (what, press) in keeps {
            let mut c = latched();
            assert!(press(&mut c), "{what} refused");
            assert!(c.rt_took_out_at().is_some(), "{what} keeps the latch");
        }
        // A TAKE refused by RT keeps it (RT incomplete again, nothing taken).
        let mut c = latched();
        c.note_core_rt(5, Some(rt_report(S::Incomplete, true)));
        assert!(c.take(6, None, None).is_err());
        assert_eq!(c.rt_took_out_at(), Some(3));
    }

    /// A restored take taken out by a required incomplete report latches
    /// `rt_took_out` like any other take-out.
    #[test]
    fn a_restored_take_taken_out_by_rt_latches_rt_took_out() {
        use crate::live::{LiveState, SavedShow};
        use notele_ipc::rtmon::State as S;
        let saved = LiveState {
            show: Some(SavedShow {
                name: "Test".into(),
                digest: [7; 32],
            }),
            taken: vec![1001],
            output: OutputMode::Normal,
        };
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.note_core_rt(2, Some(rt_report(S::Incomplete, true)));
        c.restore_live(3, &saved).unwrap();
        assert!(c.taken().is_empty());
        assert_eq!(c.rt_took_out_at(), Some(3));
        assert_eq!(c.health_json(4)["rt_took_out_at"], 3);
    }

    /// B1 (Rayleigh's build note): red FAULT is `rt_take_block ==
    /// "rt_incomplete"`, amber UNPROTECTED is `rt_state == "incomplete"`
    /// with a null take_block. A mixed config (one process required, the
    /// other not) reads each correctly, and `/health` carries each
    /// process's state and `required` (P2).
    #[test]
    fn a_mixed_rt_config_is_red_only_for_the_required_process() {
        use notele_ipc::rtmon::State as S;
        // Core required and complete, render not required and incomplete:
        // amber, TAKE allowed, nothing taken out, no latch.
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.note_core_rt(2, Some(rt_report(S::Complete, true)));
        c.note_render_rt(2, Some(rt_report(S::Incomplete, false)));
        assert_eq!(c.take(3, None, None), Ok(true));
        assert!(!c.note_render_rt(4, Some(rt_report(S::Incomplete, false))));
        assert_eq!(c.taken().len(), 2);
        let h = c.health_json(5);
        assert_eq!(h["rt_state"], "incomplete");
        assert_eq!(h["rt_required"], true, "the core is required");
        assert_eq!(h["rt_take_block"], Value::Null);
        assert_eq!(h["rt_core"], "complete");
        assert_eq!(h["rt_core_required"], true);
        assert_eq!(h["rt_render"], "incomplete");
        assert_eq!(h["rt_render_required"], false);
        assert_eq!(h["rt_took_out_at"], Value::Null);
        let a = c.alarms(5);
        assert!(
            a.iter()
                .filter(|a| a.code.starts_with("rt_"))
                .all(|a| a.severity == "amber")
        );
        assert_eq!(alarm(&a, "rt_incomplete").unwrap().severity, "amber");
        assert!(alarm(&a, "rt_took_out").is_none());

        // Core required and incomplete, render not required and complete:
        // red, TAKE refused, taken out, latched.
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.note_render_rt(2, Some(rt_report(S::Complete, false)));
        assert_eq!(c.take(3, None, None), Ok(true));
        assert!(c.note_core_rt(4, Some(rt_report(S::Incomplete, true))));
        let h = c.health_json(5);
        assert_eq!(h["rt_take_block"], "rt_incomplete");
        assert_eq!(h["rt_core"], "incomplete");
        assert_eq!(h["rt_core_required"], true);
        assert_eq!(h["rt_render"], "complete");
        assert_eq!(h["rt_render_required"], false);
        assert_eq!(h["rt_took_out_at"], 4);
        assert_eq!(
            alarm(&c.alarms(5), "rt_incomplete").unwrap().severity,
            "red"
        );

        // Both incomplete, only the render required: red from the render.
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.note_core_rt(2, Some(rt_report(S::Incomplete, false)));
        assert_eq!(c.take(3, None, None), Ok(true));
        assert!(c.note_render_rt(4, Some(rt_report(S::Incomplete, true))));
        assert_eq!(c.health_json(5)["rt_take_block"], "rt_incomplete");

        // Not-required incomplete beside a required starting process: not
        // FAULT (take_block rt_starting), nothing taken out.
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.note_core_rt(2, Some(rt_report(S::Complete, true)));
        c.note_render_rt(2, Some(rt_report(S::Complete, true)));
        assert_eq!(c.take(3, Some(GraphicId(1001)), None), Ok(true));
        c.note_core_rt(4, Some(rt_report(S::Incomplete, false)));
        assert!(!c.note_render_rt(4, Some(rt_report(S::Starting, true))));
        let h = c.health_json(5);
        assert_eq!(h["rt_state"], "incomplete");
        assert_eq!(h["rt_take_block"], "rt_starting");
        assert_eq!(c.taken().len(), 1);
        assert_eq!(h["rt_took_out_at"], Value::Null);

        // Unknown reports: null per process.
        let c = Control::new(0);
        let h = c.health_json(1);
        assert_eq!(h["rt_core"], Value::Null);
        assert_eq!(h["rt_core_required"], Value::Null);
        assert_eq!(h["rt_render"], Value::Null);
        assert_eq!(h["rt_render_required"], Value::Null);
    }

    /// Not required: amber, TAKE allowed, nothing taken out.
    #[test]
    fn a_not_required_incomplete_report_is_amber_and_allows_take() {
        use notele_ipc::rtmon::State as S;
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        assert!(!c.note_core_rt(2, Some(rt_report(S::Incomplete, false))));
        assert_eq!(c.take(3, Some(GraphicId(1001)), None), Ok(true));
        assert!(!c.note_core_rt(4, Some(rt_report(S::Incomplete, false))));
        assert_eq!(c.taken().len(), 1);
        let a = c.alarms(5);
        assert_eq!(alarm(&a, "rt_incomplete").unwrap().severity, "amber");
        assert_eq!(c.rt_json()["take_block"], Value::Null);
        assert_eq!(c.rt_json()["required"], false);
    }

    /// A required reporter starting: TAKE refused with rt_starting, no
    /// alarm, nothing taken out; what is taken stays.
    #[test]
    fn a_required_starting_report_refuses_take_without_an_alarm() {
        use notele_ipc::rtmon::State as S;
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        assert_eq!(c.take(2, Some(GraphicId(1001)), None), Ok(true));
        assert!(!c.note_render_rt(3, Some(rt_report(S::Starting, true))));
        assert_eq!(c.taken().len(), 1);
        let e = c.take(4, Some(GraphicId(1002)), None).unwrap_err();
        assert_eq!((e.status(), e.code()), (409, "rt_starting"));
        assert!(e.message().contains("render's required"), "{}", e.message());
        // Already taken: no change, not refused.
        assert_eq!(c.take(5, Some(GraphicId(1001)), None), Ok(false));
        assert!(alarm(&c.alarms(6), "rt_incomplete").is_none());
        assert_eq!(c.rt_json()["take_block"], "rt_starting");
    }

    /// Unknown reports (an older peer, no render) gate nothing; a render
    /// disconnect clears the render's report.
    #[test]
    fn unknown_reports_gate_nothing_and_a_disconnect_clears_the_render_report() {
        use notele_ipc::rtmon::State as S;
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        assert_eq!(c.rt().state(), "unknown");
        assert_eq!(c.rt_json()["core"], Value::Null);
        assert!(!c.note_core_rt(2, None));
        assert_eq!(c.take(3, Some(GraphicId(1001)), None), Ok(true));
        assert!(alarm(&c.alarms(3), "rt_incomplete").is_none());
        c.note_render_connected(4, true);
        assert!(!c.note_render_rt(5, Some(rt_report(S::Starting, true))));
        assert_eq!(
            c.take(6, Some(GraphicId(1002)), None).map_err(|e| e.code()),
            Err("rt_starting")
        );
        c.note_render_connected(7, false);
        assert_eq!(c.rt().render, None);
        assert!(
            c.events()
                .iter()
                .any(|e| e.message == "render RT unknown (disconnected)")
        );
        assert_eq!(c.take(8, Some(GraphicId(1002)), None), Ok(true));
        // Both off: off, no gate.
        c.note_core_rt(9, Some(RtReport::off()));
        c.note_render_rt(9, Some(RtReport::off()));
        assert_eq!((c.rt().state(), c.rt().state_code()), ("off", 1));
        c.note_core_rt(10, Some(rt_report(S::Complete, true)));
        assert_eq!(c.rt().state(), "complete");
    }

    /// A restored take is not a new TAKE, but a required incomplete report
    /// takes it out: at once when the report is already known, else when
    /// the report arrives.
    #[test]
    fn a_restored_take_is_taken_out_by_a_required_incomplete_report() {
        use crate::live::{LiveState, SavedShow};
        use notele_ipc::rtmon::State as S;
        let saved = LiveState {
            show: Some(SavedShow {
                name: "Test".into(),
                digest: [7; 32],
            }),
            taken: vec![1001],
            output: OutputMode::Normal,
        };
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.restore_live(2, &saved).unwrap();
        assert_eq!(c.taken().len(), 1);
        assert!(c.note_core_rt(3, Some(rt_report(S::Incomplete, true))));
        assert!(c.taken().is_empty());
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.note_core_rt(2, Some(rt_report(S::Incomplete, true)));
        let what = c.restore_live(3, &saved).unwrap();
        assert!(c.taken().is_empty(), "{what}");
        assert!(what.contains("then taken out"), "{what}");
    }

    /// A core that is gone or restarting (its request fails with a
    /// connection error) has no RT state: unknown at once, logged once;
    /// the new core then reports starting, then complete.
    #[test]
    fn a_core_connection_failure_makes_its_rt_report_unknown() {
        use crate::vcore::VcoreError;
        use notele_ipc::rtmon::State as S;
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.note_core_rt(2, Some(rt_report(S::Complete, true)));
        assert!(c.rt().core.is_some());
        assert!(!c.note_core_rt_error(3, &VcoreError::Io("peer closed the connection".into())));
        assert_eq!(c.rt().core, None, "a dead core's report is not kept");
        c.note_core_rt_error(4, &VcoreError::Connect("no socket".into()));
        let gone: Vec<&Event> = c
            .events()
            .iter()
            .filter(|e| e.kind == "rt" && e.message.starts_with("video core RT unknown"))
            .collect();
        assert_eq!(gone.len(), 1, "{:?}", c.events());
        assert!(
            gone[0].message.contains("not reachable"),
            "{}",
            gone[0].message
        );
        // The restarted core: starting (TAKE held), then complete.
        c.note_core_rt(5, Some(rt_report(S::Starting, true)));
        assert_eq!(
            c.take(6, Some(GraphicId(1001)), None).map_err(|e| e.code()),
            Err("rt_starting")
        );
        c.note_core_rt(7, Some(rt_report(S::Complete, true)));
        assert_eq!(c.take(8, Some(GraphicId(1001)), None), Ok(true));
        // A refusal by an older core is unknown too.
        assert!(!c.note_core_rt_error(9, &VcoreError::BadRequest));
        assert_eq!(c.rt().core, None);
    }

    /// F1 (PR #59 re-review), end to end through the real monitor and
    /// `Control::note_core_rt`: a refused input thread then a failed
    /// thread listing (`EMFILE`), and a demoted own thread whose
    /// scheduling read-back fails, keep TAKE refused (`rt_incomplete`) and
    /// every graphic out. Positive controls: the input thread really ending
    /// lets TAKE through; a read-back that works shows the loss and keeps
    /// TAKE refused until the regrant.
    #[test]
    fn a_failed_rt_observation_keeps_take_refused() {
        use notele_ipc::rtkit::Task;
        use notele_ipc::rtmon::fake::FakeRt;
        use notele_ipc::rtmon::{
            Monitor, MonitorConfig, OwnReg, OwnSpec, PERIOD, Policy, RETRY_AFTER, RtSys,
        };
        use std::sync::OnceLock;
        const PID: u64 = 100;
        let cfg = MonitorConfig {
            prefix: "notele-video",
            thread_name: "notele-rtw".into(),
            policy: Policy::Rtkit,
            required: true,
            own: ["notele-cap", "notele-mix", "notele-out"]
                .iter()
                .map(|n| OwnSpec {
                    name: (*n).into(),
                    want: 20,
                })
                .collect(),
            external: vec!["ndir:video".into()],
            external_want: 19,
            fault: None,
        };
        let setup = || {
            let fake = FakeRt::new(PID);
            let regs: Vec<OnceLock<OwnReg>> = (0..3u64)
                .map(|i| {
                    let tid = 201 + i;
                    fake.with(|s| {
                        s.tasks.push(Task {
                            tid,
                            name: ["notele-cap", "notele-mix", "notele-out"][i as usize].into(),
                            policy: 0,
                        });
                        s.sched.insert(tid, (2, 20));
                    });
                    let l = OnceLock::new();
                    let _ = l.set(OwnReg {
                        tid,
                        sched_ok: true,
                        others_ok: true,
                        detail: "rtkit rr ok".into(),
                    });
                    l
                })
                .collect();
            fake.spawn(501, "ndir:video");
            let m = Monitor::new(cfg.clone(), PID, Some(101), fake.now());
            (fake, regs, m)
        };

        // 1: refused, then the listing fails.
        let (fake, regs, mut m) = setup();
        fake.with(|s| {
            s.refuse.insert(501);
        });
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.note_core_rt(2, Some(m.pass(&*fake, &regs).clone()));
        assert_eq!(c.rt().take_block(), Some("rt_incomplete"));
        fake.with(|s| s.tasks_error = Some(24));
        for t in 0..10u64 {
            fake.advance(PERIOD);
            c.note_core_rt(3 + t, Some(m.pass(&*fake, &regs).clone()));
            assert_eq!(c.rt().take_block(), Some("rt_incomplete"), "pass {t}");
        }
        let e = c.take(20, Some(GraphicId(1001)), None).unwrap_err();
        assert_eq!((e.status(), e.code()), (409, "rt_incomplete"));
        assert!(
            e.message().contains("ndir:video refused"),
            "{}",
            e.message()
        );
        // Positive control: the listing works and the thread really ended.
        fake.with(|s| s.tasks_error = None);
        fake.end(501);
        fake.advance(PERIOD);
        c.note_core_rt(21, Some(m.pass(&*fake, &regs).clone()));
        assert_eq!(c.rt().take_block(), None);
        assert_eq!(c.take(22, Some(GraphicId(1001)), None), Ok(true));

        // 2: a granted own thread demoted, its read-back failing.
        let (fake, regs, mut m) = setup();
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.note_core_rt(2, Some(m.pass(&*fake, &regs).clone()));
        assert_eq!(c.rt().take_block(), None);
        assert_eq!(c.take(3, Some(GraphicId(1001)), None), Ok(true));
        fake.with(|s| {
            s.sched.insert(202, (0, 0));
            s.sched_error.insert(202, 5);
        });
        fake.advance(PERIOD);
        let r = m.pass(&*fake, &regs).clone();
        assert!(
            r.threads
                .iter()
                .any(|t| t.tid == 202 && t.outcome == notele_ipc::rtmon::Outcome::Unverified),
            "{r:?}"
        );
        assert!(c.note_core_rt(4, Some(r)), "taken out");
        assert!(c.taken().is_empty());
        assert_eq!(c.rt().take_block(), Some("rt_incomplete"));
        let e = c.take(5, Some(GraphicId(1001)), None).unwrap_err();
        assert!(
            e.message().contains("notele-mix unverified"),
            "{}",
            e.message()
        );
        // Positive control: the read works and shows the loss.
        fake.with(|s| s.sched_error.clear());
        fake.advance(PERIOD);
        let r = m.pass(&*fake, &regs).clone();
        assert!(
            r.threads
                .iter()
                .any(|t| t.tid == 202 && t.outcome == notele_ipc::rtmon::Outcome::Lost),
            "{r:?}"
        );
        c.note_core_rt(6, Some(r));
        assert_eq!(c.rt().take_block(), Some("rt_incomplete"));
        fake.advance(RETRY_AFTER);
        c.note_core_rt(7, Some(m.pass(&*fake, &regs).clone()));
        assert_eq!(c.rt().take_block(), None, "regranted");
    }
}
