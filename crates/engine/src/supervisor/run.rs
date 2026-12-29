//! The supervisor's main loop (SPEC §3.3, D-068 a to e): every 5 ms it
//! looks at each child (`Child::try_wait`, then its heartbeat) and at each
//! channel's video-core status block, restarts what exited or hung under
//! the rules of [`super::policy`], beats its own status block every 100 ms
//! and pings the systemd watchdog every 500 ms. It never waits on a child:
//! a killed child that has not been reaped yet is reaped on a later turn.

use std::os::unix::process::ExitStatusExt;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

use notele_core::ChannelId;
use notele_core::time::RunId;
use notele_ipc::status::{Heartbeat, STATUS_COUNTERS};
use notele_ipc::{ProcessRole, ShmNames, StatusReader, StatusWriter, now};

use super::config::SupervisorConfig;
use super::events::{EventLine, EventLog};
use super::notify::Notifier;
use super::policy::{
    Backoff, BeatSeen, BeatWatch, ChildRole, CoreNote, CoreWatch, Liveness, POLL_NS, SELF_BEAT_NS,
    StormWindow, WATCHDOG_PING_NS,
};

/// The supervisor status block's counters (`/<prefix>-st-sup`, D-068 e).
pub mod counter {
    pub const RESTARTS_CONTROL: usize = 0;
    pub const RESTARTS_RENDER: usize = 1;
    /// Analysis joins in M4-03; always 0 until then.
    pub const RESTARTS_ANALYSIS: usize = 2;
    /// Children killed because their heartbeat was too old.
    pub const HUNG_KILLS: usize = 3;
    /// Children killed because they wrote no heartbeat within the start
    /// grace.
    pub const GRACE_KILLS: usize = 4;
    pub const ALARMS_RAISED: usize = 5;
    /// New video-core `RunId`s seen.
    pub const CORE_RESTARTS: usize = 6;
    pub const CORE_STALE: usize = 7;
    pub const SPAWN_FAILURES: usize = 8;
    /// Children running now.
    pub const CHILDREN_RUNNING: usize = 9;
    pub const WATCHDOG_PINGS: usize = 10;
    pub const NOTIFY_FAILURES: usize = 11;
    pub const EVENTS_FILE_FAILURES: usize = 12;
    /// Turns of the main loop that took longer than its 5 ms period.
    pub const LOOP_OVERRUNS: usize = 13;
}

/// The supervisor heartbeat's `state`.
pub mod state {
    pub const RUNNING: u32 = 1;
    pub const STOPPING: u32 = 2;
}

/// A child's status block is reopened at most this often while its beat is
/// not this child's (a render unlinks its block when it ends; the next one
/// creates a new one).
const CHILD_REOPEN_NS: u64 = 20_000_000;
/// A core's block is reopened at most this often while it is missing or
/// stale.
const CORE_REOPEN_NS: u64 = 100_000_000;

enum SlotRun {
    /// To be started at `at` (a render also only once its core is live).
    Due {
        at: u64,
        /// When the previous run's exit was detected.
        exited_at: Option<u64>,
        waiting_logged: bool,
    },
    Running {
        child: Child,
        watch: BeatWatch,
        /// The core's run when the render was started.
        core_run: Option<RunId>,
        exited_at: Option<u64>,
    },
}

struct Slot {
    role: ChildRole,
    channel: Option<ChannelId>,
    /// Index into `cores` (renders).
    core: Option<usize>,
    argv: Vec<String>,
    status_name: String,
    reader: Option<StatusReader>,
    reader_tried: Option<u64>,
    backoff: Backoff,
    storm: StormWindow,
    run: SlotRun,
    foreign_logged: bool,
}

struct CoreSlot {
    channel: ChannelId,
    name: String,
    reader: Option<StatusReader>,
    tried: Option<u64>,
    watch: CoreWatch,
}

/// The running supervisor.
pub struct Supervisor {
    cfg: SupervisorConfig,
    slots: Vec<Slot>,
    cores: Vec<CoreSlot>,
    reaping: Vec<(Child, ChildRole, Option<ChannelId>)>,
    pub log: EventLog,
    status: Option<StatusWriter>,
    notifier: Notifier,
    counters: [u64; STATUS_COUNTERS],
    ready_sent: bool,
    last_self_beat: Option<u64>,
    last_ping: Option<u64>,
}

fn ch_num(c: Option<ChannelId>) -> Option<u64> {
    c.map(|c| u64::from(c.0))
}

fn line(t: u64, event: &str, role: ChildRole, channel: Option<ChannelId>) -> EventLine {
    let l = EventLine::new(t, event).str("role", role.name());
    match ch_num(channel) {
        Some(c) => l.num("channel", c),
        None => l,
    }
}

/// `"signal 9"` or `"code 0"`.
pub fn describe_exit(st: ExitStatus) -> String {
    match (st.signal(), st.code()) {
        (Some(s), _) => format!("signal {s}"),
        (None, Some(c)) => format!("code {c}"),
        (None, None) => "unknown".to_owned(),
    }
}

/// Reads a heartbeat from `reader`, reopening `name` (at most every
/// `every_ns`) when there is no reader or the beat read is not `wanted`.
fn read_beat(
    reader: &mut Option<StatusReader>,
    tried: &mut Option<u64>,
    name: &str,
    now_ns: u64,
    every_ns: u64,
    wanted: impl Fn(&Heartbeat) -> bool,
) -> Option<Heartbeat> {
    let first = reader.as_ref().and_then(|r| r.heartbeat().ok());
    if first.as_ref().is_some_and(&wanted) {
        return first;
    }
    if tried.is_some_and(|t| now_ns.saturating_sub(t) < every_ns) {
        return first;
    }
    *tried = Some(now_ns);
    match StatusReader::open(name) {
        Ok(r) => {
            let hb = r.heartbeat().ok();
            *reader = Some(r);
            hb.or(first)
        }
        Err(_) => first,
    }
}

impl Supervisor {
    /// Sets up the slots, the event log and the status block. Nothing is
    /// started until the first [`Supervisor::tick`].
    pub fn new(
        cfg: SupervisorConfig,
        log: EventLog,
        notifier: Notifier,
    ) -> Result<Supervisor, String> {
        let names = ShmNames::new(&cfg.shm_prefix).map_err(|e| e.to_string())?;
        let cores: Vec<CoreSlot> = cfg
            .channels
            .iter()
            .map(|&c| CoreSlot {
                channel: c,
                name: names.status(ProcessRole::VideoCore, Some(c)),
                reader: None,
                tried: None,
                watch: CoreWatch::default(),
            })
            .collect();
        let due = SlotRun::Due {
            at: 0,
            exited_at: None,
            waiting_logged: false,
        };
        let mut slots = vec![Slot {
            role: ChildRole::Control,
            channel: None,
            core: None,
            argv: cfg.expand(&cfg.control_argv, None),
            status_name: names.status(ProcessRole::Control, None),
            reader: None,
            reader_tried: None,
            backoff: Backoff::default(),
            storm: StormWindow::default(),
            run: due,
            foreign_logged: false,
        }];
        if let Some(r) = &cfg.render_argv {
            for (i, &c) in cfg.channels.iter().enumerate() {
                slots.push(Slot {
                    role: ChildRole::Render,
                    channel: Some(c),
                    core: Some(i),
                    argv: cfg.expand(r, Some(c)),
                    status_name: names.status(ProcessRole::Render, Some(c)),
                    reader: None,
                    reader_tried: None,
                    backoff: Backoff::default(),
                    storm: StormWindow::default(),
                    run: SlotRun::Due {
                        at: 0,
                        exited_at: None,
                        waiting_logged: false,
                    },
                    foreign_logged: false,
                });
            }
        }
        let mut sup = Supervisor {
            slots,
            cores,
            reaping: Vec::new(),
            log,
            status: None,
            notifier,
            counters: [0; STATUS_COUNTERS],
            ready_sent: false,
            last_self_beat: None,
            last_ping: None,
            cfg,
        };
        let t = now().0;
        sup.log.emit(
            EventLine::new(t, "supervisor_start")
                .num("pid", u64::from(std::process::id()))
                .str("shm_prefix", &sup.cfg.shm_prefix)
                .num("channels", sup.cfg.channels.len() as u64)
                .num("start_grace_ms", sup.cfg.start_grace_ms)
                .str(
                    "notify",
                    if sup.notifier.enabled() {
                        "systemd"
                    } else {
                        "none"
                    },
                ),
        );
        match StatusWriter::open_or_create(
            &names.status(ProcessRole::Supervisor, None),
            ProcessRole::Supervisor,
            None,
        ) {
            Ok((w, _)) => sup.status = Some(w),
            Err(e) => sup
                .log
                .emit(EventLine::new(t, "status_block_failed").str("reason", &e.to_string())),
        }
        Ok(sup)
    }

    /// The supervisor's counters (the status block's, D-068 e).
    pub fn counters(&self) -> [u64; STATUS_COUNTERS] {
        self.counters
    }

    /// The pids of the running children (tests, `stop`).
    pub fn child_pids(&self) -> Vec<(ChildRole, Option<ChannelId>, u32)> {
        self.slots
            .iter()
            .filter_map(|s| match &s.run {
                SlotRun::Running { child, .. } => Some((s.role, s.channel, child.id())),
                SlotRun::Due { .. } => None,
            })
            .collect()
    }

    fn alarm(&mut self, t: u64, name: &str, extra: impl FnOnce(EventLine) -> EventLine) {
        self.counters[counter::ALARMS_RAISED] += 1;
        self.log
            .emit(extra(EventLine::new(t, "alarm").str("alarm", name)));
    }

    /// One turn of the main loop at `t` (`CLOCK_MONOTONIC` ns).
    pub fn tick(&mut self, t: u64) {
        self.watch_cores(t);
        for i in 0..self.slots.len() {
            self.step(i, t);
        }
        self.reap();
        self.counters[counter::CHILDREN_RUNNING] = self.child_pids().len() as u64;
        self.counters[counter::EVENTS_FILE_FAILURES] = self.log.file_failures;
        if self
            .last_self_beat
            .is_none_or(|b| t.saturating_sub(b) >= SELF_BEAT_NS)
        {
            self.last_self_beat = Some(t);
            if let Some(w) = self.status.as_mut() {
                let _ = w.beat(RunId(0), state::RUNNING, None, &self.counters);
            }
        }
        if self.notifier.enabled()
            && self
                .last_ping
                .is_none_or(|p| t.saturating_sub(p) >= WATCHDOG_PING_NS)
        {
            self.last_ping = Some(t);
            match self.notifier.send("WATCHDOG=1") {
                Ok(_) => self.counters[counter::WATCHDOG_PINGS] += 1,
                Err(_) => self.counters[counter::NOTIFY_FAILURES] += 1,
            }
        }
    }

    fn watch_cores(&mut self, t: u64) {
        for k in 0..self.cores.len() {
            let c = &mut self.cores[k];
            let hb = read_beat(
                &mut c.reader,
                &mut c.tried,
                &c.name,
                t,
                CORE_REOPEN_NS,
                |h| t.saturating_sub(h.at.0) <= super::policy::CORE_STALE_NS,
            );
            let seen = hb.map(|h| (h.pid, h.run, h.at.0));
            let notes = c.watch.observe(t, seen);
            let ch = u64::from(c.channel.0);
            for n in notes {
                match n {
                    CoreNote::Live { pid, run } => self.log.emit(
                        EventLine::new(t, "core_live")
                            .num("channel", ch)
                            .num("pid", u64::from(pid))
                            .num("run", run.0),
                    ),
                    CoreNote::Stale { pid, run, age_ns } => {
                        self.counters[counter::CORE_STALE] += 1;
                        self.log.emit(
                            EventLine::new(t, "core_stale")
                                .num("channel", ch)
                                .num("pid", u64::from(pid))
                                .num("run", run.0)
                                .ms("age_ms", age_ns),
                        );
                        self.alarm(t, "vcore_stale", |l| {
                            l.num("channel", ch)
                                .num("pid", u64::from(pid))
                                .ms("age_ms", age_ns)
                        });
                    }
                    CoreNote::Restarted { pid, old, new } => {
                        self.counters[counter::CORE_RESTARTS] += 1;
                        self.log.emit(
                            EventLine::new(t, "core_restarted")
                                .num("channel", ch)
                                .num("pid", u64::from(pid))
                                .num("old_run", old.0)
                                .num("run", new.0),
                        );
                        self.alarm(t, "vcore_restarted", |l| {
                            l.num("channel", ch)
                                .num("pid", u64::from(pid))
                                .num("run", new.0)
                        });
                    }
                    CoreNote::Absent => {
                        self.log
                            .emit(EventLine::new(t, "core_absent").num("channel", ch));
                        self.alarm(t, "vcore_absent", |l| l.num("channel", ch));
                    }
                }
            }
        }
    }

    fn step(&mut self, i: usize, t: u64) {
        let grace_ns = self.cfg.start_grace_ms.saturating_mul(1_000_000);
        let live_run = self.slots[i]
            .core
            .and_then(|k| self.cores.get(k))
            .and_then(|c| c.watch.live_run());
        let newest_core_run = self.slots[i]
            .core
            .and_then(|k| self.cores.get(k))
            .and_then(|c| c.watch.run);
        let s = &mut self.slots[i];
        match &mut s.run {
            SlotRun::Due {
                at,
                exited_at,
                waiting_logged,
            } => {
                if t < *at {
                    return;
                }
                if s.role == ChildRole::Render && live_run.is_none() {
                    if !*waiting_logged {
                        *waiting_logged = true;
                        self.log
                            .emit(line(t, "waiting_for_core", s.role, s.channel));
                    }
                    return;
                }
                let exited_at = *exited_at;
                self.spawn(i, t, live_run, exited_at);
            }
            SlotRun::Running {
                child,
                watch,
                core_run,
                exited_at,
            } => {
                let (role, channel, pid) = (s.role, s.channel, watch.pid);
                match child.try_wait() {
                    Ok(Some(st)) => {
                        let why = describe_exit(st);
                        let core_restarted =
                            role == ChildRole::Render && *core_run != newest_core_run;
                        self.exited(i, t, &why, "exited", core_restarted);
                        return;
                    }
                    Ok(None) => {}
                    Err(e) => {
                        let _ = child.kill();
                        let why = format!("wait failed: {e}");
                        self.exited(i, t, &why, "wait_failed", false);
                        return;
                    }
                }
                let spawned = watch.spawned;
                let hb = read_beat(
                    &mut s.reader,
                    &mut s.reader_tried,
                    &s.status_name,
                    t,
                    CHILD_REOPEN_NS,
                    |h| {
                        h.pid == pid
                            && h.at.0 >= spawned
                            && t.saturating_sub(h.at.0) < role.hung_ns() / 2
                    },
                );
                if let Some(h) = hb {
                    match watch.observe(h.pid, h.at.0) {
                        BeatSeen::Valid { first: true } => {
                            let mut l = line(h.at.0, "ready", role, channel)
                                .num("pid", u64::from(pid))
                                .ms("start_ms", h.at.0.saturating_sub(spawned));
                            if let Some(x) = *exited_at {
                                l = l.ms("restart_ms", h.at.0.saturating_sub(x));
                            }
                            self.log.emit(l);
                            s.foreign_logged = false;
                        }
                        BeatSeen::Foreign { pid: other } if !s.foreign_logged => {
                            s.foreign_logged = true;
                            self.log.emit(
                                line(t, "foreign_beat", role, channel)
                                    .num("pid", u64::from(pid))
                                    .num("beat_pid", u64::from(other)),
                            );
                        }
                        _ => {}
                    }
                }
                match watch.verdict(t, role.hung_ns(), grace_ns) {
                    Liveness::Hung { age_ns } => {
                        let _ = child.kill();
                        self.counters[counter::HUNG_KILLS] += 1;
                        self.log.emit(
                            line(t, "hung_kill", role, channel)
                                .num("pid", u64::from(pid))
                                .ms("age_ms", age_ns),
                        );
                        let why = format!("heartbeat {} ms old", age_ns / 1_000_000);
                        self.exited(i, t, &why, "hung", false);
                    }
                    Liveness::NoFirstBeat => {
                        let _ = child.kill();
                        self.counters[counter::GRACE_KILLS] += 1;
                        self.log.emit(
                            line(t, "grace_kill", role, channel)
                                .num("pid", u64::from(pid))
                                .num("grace_ms", grace_ns / 1_000_000),
                        );
                        let why = format!("no heartbeat within {} ms", grace_ns / 1_000_000);
                        self.exited(i, t, &why, "no_first_beat", false);
                    }
                    Liveness::Starting | Liveness::Alive => {}
                }
            }
        }
    }

    fn spawn(&mut self, i: usize, t: u64, core_run: Option<RunId>, exited_at: Option<u64>) {
        let s = &mut self.slots[i];
        let (role, channel) = (s.role, s.channel);
        let Some(program) = s.argv.first() else {
            return;
        };
        let res = Command::new(program)
            .args(&s.argv[1..])
            .stdin(Stdio::null())
            .spawn();
        match res {
            Ok(child) => {
                let pid = child.id();
                // The beat is taken from a fresh mapping (the block may have
                // been replaced since the last run).
                s.reader = None;
                s.reader_tried = None;
                s.foreign_logged = false;
                s.run = SlotRun::Running {
                    child,
                    watch: BeatWatch::new(pid, t),
                    core_run,
                    exited_at,
                };
                let mut l = line(t, "spawn", role, channel).num("pid", u64::from(pid));
                if let Some(r) = core_run {
                    l = l.num("core_run", r.0);
                }
                self.log.emit(l);
                if role == ChildRole::Control && !self.ready_sent {
                    self.ready_sent = true;
                    match self.notifier.send("READY=1") {
                        Ok(true) => self.log.emit(EventLine::new(t, "notify_ready")),
                        Ok(false) => {}
                        Err(e) => {
                            self.counters[counter::NOTIFY_FAILURES] += 1;
                            self.log
                                .emit(EventLine::new(t, "notify_failed").str("reason", &e));
                        }
                    }
                }
            }
            Err(e) => {
                self.counters[counter::SPAWN_FAILURES] += 1;
                self.log.emit(
                    line(t, "spawn_failed", role, channel)
                        .str("program", program)
                        .str("reason", &e.to_string()),
                );
                let delay = s.backoff.after_exit(0, false);
                s.run = SlotRun::Due {
                    at: t.saturating_add(delay),
                    exited_at,
                    waiting_logged: false,
                };
                if delay > 0 {
                    self.log
                        .emit(line(t, "backoff", role, channel).ms("delay_ms", delay));
                }
            }
        }
    }

    /// The child of slot `i` exited (or was killed) at `t`: schedules the
    /// next start under the back-off and counts it.
    fn exited(&mut self, i: usize, t: u64, why: &str, reason: &str, core_restarted: bool) {
        let s = &mut self.slots[i];
        let (role, channel) = (s.role, s.channel);
        let old = std::mem::replace(
            &mut s.run,
            SlotRun::Due {
                at: t,
                exited_at: Some(t),
                waiting_logged: false,
            },
        );
        let SlotRun::Running { child, watch, .. } = old else {
            return;
        };
        let run_ns = t.saturating_sub(watch.spawned);
        let delay = s.backoff.after_exit(run_ns, core_restarted);
        if let SlotRun::Due { at, .. } = &mut s.run {
            *at = t.saturating_add(delay);
        }
        let storm = s.storm.restart(t);
        let in_window = s.storm.count(t) as u64;
        // A child that exited was reaped by `try_wait`; one this supervisor
        // killed is reaped on a later turn, never waited for here (one stuck
        // in the kernel must not stop the loop), and logged as `reaped`.
        if reason != "exited" {
            self.reaping.push((child, role, channel));
        }
        self.counters[match role {
            ChildRole::Control => counter::RESTARTS_CONTROL,
            ChildRole::Render => counter::RESTARTS_RENDER,
        }] += 1;
        let mut l = line(t, "exit", role, channel)
            .num("pid", u64::from(watch.pid))
            .str("reason", reason)
            .str("exit", why)
            .ms("run_ms", run_ns)
            .ms("next_start_ms", delay);
        if core_restarted {
            l = l.str("core", "restarted");
        }
        self.log.emit(l);
        if delay > 0 {
            self.log
                .emit(line(t, "backoff", role, channel).ms("delay_ms", delay));
        }
        if storm {
            self.alarm(t, "restart_storm", |l| {
                let l = l
                    .str("role", role.name())
                    .num("restarts_in_60_s", in_window);
                match ch_num(channel) {
                    Some(c) => l.num("channel", c),
                    None => l,
                }
            });
        }
    }

    fn reap(&mut self) {
        let mut k = 0;
        while k < self.reaping.len() {
            match self.reaping[k].0.try_wait() {
                Ok(None) => k += 1,
                r => {
                    let (child, role, channel) = self.reaping.swap_remove(k);
                    let mut l =
                        line(now().0, "reaped", role, channel).num("pid", u64::from(child.id()));
                    if let Ok(Some(st)) = r {
                        l = l.str("exit", &describe_exit(st));
                    }
                    self.log.emit(l);
                }
            }
        }
    }

    /// Kills every child and waits for them (the end of a `--seconds` run;
    /// under systemd the unit's cgroup is killed instead).
    pub fn stop(&mut self) {
        let t = now().0;
        if let Some(w) = self.status.as_mut() {
            let _ = w.beat(RunId(0), state::STOPPING, None, &self.counters);
        }
        for s in &mut self.slots {
            if let SlotRun::Running { child, .. } = &mut s.run {
                let _ = child.kill();
                let _ = child.wait();
            }
            s.run = SlotRun::Due {
                at: u64::MAX,
                exited_at: None,
                waiting_logged: true,
            };
        }
        for (c, _, _) in &mut self.reaping {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.reaping.clear();
        self.log.emit(EventLine::new(t, "supervisor_stop"));
    }
}

/// Runs the supervisor until killed, or for `seconds`.
pub fn run(cfg: SupervisorConfig, seconds: Option<u64>) -> Result<(), String> {
    let (log, log_err) = EventLog::open(cfg.events_file.as_deref());
    let mut sup = Supervisor::new(cfg, log, Notifier::from_env())?;
    if let Some(e) = log_err {
        sup.log
            .emit(EventLine::new(now().0, "events_file_failed").str("reason", &e));
    }
    let end = seconds.map(|s| now().0.saturating_add(s.saturating_mul(1_000_000_000)));
    loop {
        let t = now().0;
        sup.tick(t);
        if end.is_some_and(|e| t >= e) {
            break;
        }
        let spent = now().0.saturating_sub(t);
        if spent > POLL_NS {
            sup.counters[counter::LOOP_OVERRUNS] += 1;
        } else {
            std::thread::sleep(Duration::from_nanos(POLL_NS - spent));
        }
    }
    sup.stop();
    Ok(())
}
