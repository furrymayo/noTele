//! The supervisor's rules (SPEC §3.3, D-068 b to d) as pure functions of a
//! caller-supplied clock (`CLOCK_MONOTONIC` nanoseconds, `notele_ipc::now()`
//! in the process, any number in the tests). No process, file or shared
//! memory is touched here, so every rule is tested with a virtual clock.

use std::collections::VecDeque;

use notele_core::time::RunId;
use notele_ipc::ProcessRole;
use notele_ipc::status::{HUNG_CONTROL_NS, HUNG_FRAME_PROCESS_NS};

/// How often the main loop looks at its children (D-068 b): exit detection
/// is at most this late.
pub const POLL_NS: u64 = 5_000_000;
/// A run shorter than this is a quick exit; one at least this long resets
/// the back-off (SPEC §3.3).
pub const QUICK_EXIT_NS: u64 = 10_000_000_000;
/// The back-off before the next start after the second, third, fourth and
/// every later quick exit in a row (SPEC §3.3: 0.5 s, 1 s, 2 s, then 5 s).
pub const BACKOFF_NS: [u64; 4] = [500_000_000, 1_000_000_000, 2_000_000_000, 5_000_000_000];
/// The window of the `restart_storm` alarm.
pub const STORM_WINDOW_NS: u64 = 60_000_000_000;
/// Restarts of one child within [`STORM_WINDOW_NS`] that raise
/// `restart_storm` (SPEC §3.3: after the third).
pub const STORM_RESTARTS: usize = 3;
/// A video core whose heartbeat is older than this is stale (SPEC §3.3,
/// D-068 d).
pub const CORE_STALE_NS: u64 = HUNG_FRAME_PROCESS_NS;
/// How long a core's status block may be missing before `vcore_absent` is
/// raised (the supervisor and the core start together).
pub const CORE_ABSENT_GRACE_NS: u64 = 1_000_000_000;
/// The supervisor's own heartbeat period (D-068 e).
pub const SELF_BEAT_NS: u64 = 100_000_000;
/// The systemd watchdog ping period (D-068 e; `WatchdogSec=3`).
pub const WATCHDOG_PING_NS: u64 = 500_000_000;

/// The children the supervisor runs (SPEC §3.1; analysis joins in M4-03).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChildRole {
    Control,
    Render,
}

impl ChildRole {
    pub fn name(self) -> &'static str {
        match self {
            ChildRole::Control => "control",
            ChildRole::Render => "render",
        }
    }

    pub fn process_role(self) -> ProcessRole {
        match self {
            ChildRole::Control => ProcessRole::Control,
            ChildRole::Render => ProcessRole::Render,
        }
    }

    /// The heartbeat age past which the child hangs (SPEC §3.3).
    pub fn hung_ns(self) -> u64 {
        match self {
            ChildRole::Control => HUNG_CONTROL_NS,
            ChildRole::Render => HUNG_FRAME_PROCESS_NS,
        }
    }
}

/// The restart delay of one child (SPEC §3.3, D-068 c).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Backoff {
    /// Quick exits in a row after the first restart.
    quick: u32,
    /// Whether the child has been restarted at least once (its first exit
    /// is restarted at once, whatever its run time).
    restarted: bool,
}

impl Backoff {
    /// The delay before the next start of a child that ran `run_ns` before
    /// it exited. `core_restarted`: a render that exited because its video
    /// core restarted, started again without back-off (D-068 c).
    pub fn after_exit(&mut self, run_ns: u64, core_restarted: bool) -> u64 {
        let was_restarted = self.restarted;
        self.restarted = true;
        if core_restarted {
            return 0;
        }
        if run_ns >= QUICK_EXIT_NS {
            self.quick = 0;
            return 0;
        }
        if !was_restarted {
            return 0;
        }
        let d = BACKOFF_NS[(self.quick as usize).min(BACKOFF_NS.len() - 1)];
        self.quick = self.quick.saturating_add(1);
        d
    }
}

/// The `restart_storm` window of one child.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StormWindow {
    restarts: VecDeque<u64>,
    raised: bool,
}

impl StormWindow {
    /// Records a restart at `now`. `true` when `restart_storm` is to be
    /// raised now: the [`STORM_RESTARTS`]th restart within
    /// [`STORM_WINDOW_NS`] (once per storm; the window must fall below the
    /// count again before it is raised again).
    pub fn restart(&mut self, now: u64) -> bool {
        self.restarts.push_back(now);
        while self
            .restarts
            .front()
            .is_some_and(|t| now.saturating_sub(*t) >= STORM_WINDOW_NS)
        {
            self.restarts.pop_front();
        }
        while self.restarts.len() > 64 {
            self.restarts.pop_front();
        }
        if self.restarts.len() >= STORM_RESTARTS {
            let raise = !self.raised;
            self.raised = true;
            raise
        } else {
            self.raised = false;
            false
        }
    }

    /// Restarts in the window ending at `now`.
    pub fn count(&self, now: u64) -> usize {
        self.restarts
            .iter()
            .filter(|t| now.saturating_sub(**t) < STORM_WINDOW_NS)
            .count()
    }
}

/// What one heartbeat read said about a running child.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BeatSeen {
    /// A beat of this child; `first`: its first.
    Valid { first: bool },
    /// A beat with another pid (an earlier run's, or another process's on
    /// the same block): not this child's.
    Foreign { pid: u32 },
    /// A beat with this pid but older than the spawn (pid reuse).
    Old,
}

/// The heartbeat watch of one running child (D-068 b).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BeatWatch {
    pub pid: u32,
    pub spawned: u64,
    /// Time of the newest valid beat.
    pub last: Option<u64>,
}

/// A running child's state by its heartbeat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Liveness {
    /// No beat yet, still inside the start grace.
    Starting,
    Alive,
    /// The newest beat is older than the role's limit.
    Hung {
        age_ns: u64,
    },
    /// No beat within the start grace.
    NoFirstBeat,
}

impl BeatWatch {
    pub fn new(pid: u32, spawned: u64) -> BeatWatch {
        BeatWatch {
            pid,
            spawned,
            last: None,
        }
    }

    /// Takes one heartbeat read (`pid`, `at`).
    pub fn observe(&mut self, pid: u32, at: u64) -> BeatSeen {
        if pid != self.pid {
            return BeatSeen::Foreign { pid };
        }
        if at < self.spawned {
            return BeatSeen::Old;
        }
        let first = self.last.is_none();
        self.last = Some(self.last.map_or(at, |l| l.max(at)));
        BeatSeen::Valid { first }
    }

    /// The verdict at `now`: hung past `limit_ns` since the newest valid
    /// beat, or no first beat within `grace_ns` of the spawn.
    pub fn verdict(&self, now: u64, limit_ns: u64, grace_ns: u64) -> Liveness {
        match self.last {
            None if now.saturating_sub(self.spawned) > grace_ns => Liveness::NoFirstBeat,
            None => Liveness::Starting,
            Some(t) => {
                let age_ns = now.saturating_sub(t);
                if age_ns > limit_ns {
                    Liveness::Hung { age_ns }
                } else {
                    Liveness::Alive
                }
            }
        }
    }
}

/// What the supervisor knows of one channel's video core (D-068 d).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoreState {
    /// Not looked at yet.
    Unknown,
    /// No usable status block (or never beaten) since `since`.
    Missing {
        since: u64,
        alarmed: bool,
    },
    Live {
        pid: u32,
        run: RunId,
    },
    Stale {
        pid: u32,
        run: RunId,
    },
}

/// A change of a core's state, each logged and the alarms raised.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoreNote {
    Live {
        pid: u32,
        run: RunId,
    },
    /// Alarm `vcore_stale` (Phase 1: an alarm only).
    Stale {
        pid: u32,
        run: RunId,
        age_ns: u64,
    },
    /// Alarm `vcore_restarted`: a new `RunId`.
    Restarted {
        pid: u32,
        old: RunId,
        new: RunId,
    },
    /// Alarm `vcore_absent`.
    Absent,
}

/// One channel's core watch: read-only, never touches the core.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CoreWatch {
    pub state: CoreState,
    /// The newest `RunId` seen, live or not.
    pub run: Option<RunId>,
}

impl Default for CoreWatch {
    fn default() -> Self {
        CoreWatch {
            state: CoreState::Unknown,
            run: None,
        }
    }
}

impl CoreWatch {
    /// Takes one look at `now`: `seen` is the block's newest heartbeat
    /// (`pid`, `run`, `at`), `None` when there is no block or no beat.
    /// Returns the notes in order (at most two: a restart, then live or
    /// stale).
    pub fn observe(&mut self, now: u64, seen: Option<(u32, RunId, u64)>) -> Vec<CoreNote> {
        let mut notes = Vec::new();
        let Some((pid, run, at)) = seen else {
            match self.state {
                CoreState::Missing { since, alarmed } => {
                    if !alarmed && now.saturating_sub(since) >= CORE_ABSENT_GRACE_NS {
                        self.state = CoreState::Missing {
                            since,
                            alarmed: true,
                        };
                        notes.push(CoreNote::Absent);
                    }
                }
                _ => {
                    self.state = CoreState::Missing {
                        since: now,
                        alarmed: false,
                    };
                }
            }
            return notes;
        };
        if let Some(old) = self.run
            && old != run
        {
            notes.push(CoreNote::Restarted { pid, old, new: run });
        }
        self.run = Some(run);
        let age_ns = now.saturating_sub(at);
        if age_ns <= CORE_STALE_NS {
            if self.state != (CoreState::Live { pid, run }) {
                notes.push(CoreNote::Live { pid, run });
            }
            self.state = CoreState::Live { pid, run };
        } else {
            if self.state != (CoreState::Stale { pid, run }) {
                notes.push(CoreNote::Stale { pid, run, age_ns });
            }
            self.state = CoreState::Stale { pid, run };
        }
        notes
    }

    /// The core's run when it is live now (a render may start).
    pub fn live_run(&self) -> Option<RunId> {
        match self.state {
            CoreState::Live { run, .. } => Some(run),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1_000_000_000;
    const MS: u64 = 1_000_000;

    #[test]
    fn backoff_sequence_and_reset() {
        let mut b = Backoff::default();
        // The first exit is restarted at once, even a quick one.
        assert_eq!(b.after_exit(S, false), 0);
        // Then each quick exit in a row: 0.5 s, 1 s, 2 s, then 5 s for ever.
        let got: Vec<u64> = (0..7).map(|_| b.after_exit(2 * S, false)).collect();
        assert_eq!(
            got,
            [500 * MS, S, 2 * S, 5 * S, 5 * S, 5 * S, 5 * S],
            "{got:?}"
        );
        // A run of 10 s resets: at once, then 0.5 s again.
        assert_eq!(b.after_exit(QUICK_EXIT_NS, false), 0);
        assert_eq!(b.after_exit(QUICK_EXIT_NS - 1, false), 500 * MS);
        assert_eq!(b.after_exit(1, false), S);
        // After a long first run: at once, then the quick exit backs off.
        let mut b = Backoff::default();
        assert_eq!(b.after_exit(60 * S, false), 0);
        assert_eq!(b.after_exit(S, false), 500 * MS);
    }

    #[test]
    fn core_restart_exit_has_no_backoff_and_keeps_the_sequence() {
        let mut b = Backoff::default();
        assert_eq!(b.after_exit(S, false), 0);
        assert_eq!(b.after_exit(S, false), 500 * MS);
        // The render left because its core restarted: not its fault.
        assert_eq!(b.after_exit(S, true), 0);
        assert_eq!(b.after_exit(S, true), 0);
        // The sequence goes on where it was.
        assert_eq!(b.after_exit(S, false), S);
    }

    #[test]
    fn storm_alarm_after_the_third_restart_in_60_s() {
        let mut w = StormWindow::default();
        assert!(!w.restart(0));
        assert!(!w.restart(10 * S));
        assert!(w.restart(20 * S), "third restart in 60 s");
        assert!(!w.restart(30 * S), "raised once per storm");
        assert_eq!(w.count(30 * S), 4);
        // At 61 s the restart at 0 s has left the window; 10, 20, 30 and
        // 61 s remain, still one storm.
        assert!(!w.restart(61 * S));
        assert_eq!(w.count(61 * S), 4);
        // Far apart: never.
        let mut w = StormWindow::default();
        for k in 0..10 {
            assert!(!w.restart(k * 31 * S), "restart {k}");
        }
        // A new storm after a quiet window is raised again.
        let mut w = StormWindow::default();
        assert!(!w.restart(0) && !w.restart(S));
        assert!(w.restart(2 * S));
        assert!(!w.restart(100 * S));
        assert!(!w.restart(101 * S));
        assert!(w.restart(102 * S));
    }

    #[test]
    fn start_grace_then_hung_detection() {
        let grace = 20 * S;
        let r = ChildRole::Render;
        let mut w = BeatWatch::new(42, 100 * S);
        // No beat: starting until the grace is over, then killed.
        assert_eq!(w.verdict(100 * S, r.hung_ns(), grace), Liveness::Starting);
        assert_eq!(w.verdict(120 * S, r.hung_ns(), grace), Liveness::Starting);
        assert_eq!(
            w.verdict(120 * S + 1, r.hung_ns(), grace),
            Liveness::NoFirstBeat
        );
        // Beats: alive while younger than 250 ms (render), hung after.
        assert_eq!(w.observe(42, 101 * S), BeatSeen::Valid { first: true });
        assert_eq!(w.observe(42, 101 * S), BeatSeen::Valid { first: false });
        assert_eq!(
            w.verdict(101 * S + 250 * MS, r.hung_ns(), grace),
            Liveness::Alive
        );
        assert_eq!(
            w.verdict(101 * S + 250 * MS + 1, r.hung_ns(), grace),
            Liveness::Hung {
                age_ns: 250 * MS + 1
            }
        );
        // Control's limit is 1 s.
        let c = ChildRole::Control;
        assert_eq!(w.verdict(102 * S, c.hung_ns(), grace), Liveness::Alive);
        assert_eq!(
            w.verdict(102 * S + 1, c.hung_ns(), grace),
            Liveness::Hung { age_ns: S + 1 }
        );
    }

    #[test]
    fn a_beat_with_another_pid_or_from_before_the_spawn_is_not_this_child() {
        let mut w = BeatWatch::new(42, 100 * S);
        // The block still holds the killed run's last beat (pid 41).
        assert_eq!(w.observe(41, 99 * S), BeatSeen::Foreign { pid: 41 });
        // pid reuse: this pid, but before the spawn.
        assert_eq!(w.observe(42, 99 * S), BeatSeen::Old);
        assert_eq!(w.last, None);
        // So the child is still waited for, then killed at the grace.
        assert_eq!(w.verdict(110 * S, 250 * MS, 20 * S), Liveness::Starting);
        assert_eq!(w.verdict(121 * S, 250 * MS, 20 * S), Liveness::NoFirstBeat);
        // A frozen child's last beat stays; a foreign beat never refreshes it.
        assert_eq!(w.observe(42, 101 * S), BeatSeen::Valid { first: true });
        assert_eq!(w.observe(7, 105 * S), BeatSeen::Foreign { pid: 7 });
        assert_eq!(
            w.verdict(105 * S, 250 * MS, 20 * S),
            Liveness::Hung { age_ns: 4 * S }
        );
    }

    #[test]
    fn core_watch_live_stale_restarted_absent() {
        let mut c = CoreWatch::default();
        // Missing at start: absent only after the grace, once.
        assert_eq!(c.observe(0, None), []);
        assert_eq!(c.observe(CORE_ABSENT_GRACE_NS - 1, None), []);
        assert_eq!(c.observe(CORE_ABSENT_GRACE_NS, None), [CoreNote::Absent]);
        assert_eq!(c.observe(5 * S, None), []);
        assert_eq!(c.live_run(), None);
        // Live.
        let (pid, r1) = (10, RunId(111));
        assert_eq!(
            c.observe(6 * S, Some((pid, r1, 6 * S - MS))),
            [CoreNote::Live { pid, run: r1 }]
        );
        assert_eq!(c.observe(6 * S + 5 * MS, Some((pid, r1, 6 * S))), []);
        assert_eq!(c.live_run(), Some(r1));
        // Frozen: stale past 250 ms, once.
        let notes = c.observe(6 * S + 251 * MS, Some((pid, r1, 6 * S)));
        assert_eq!(
            notes,
            [CoreNote::Stale {
                pid,
                run: r1,
                age_ns: 251 * MS
            }]
        );
        assert_eq!(c.observe(7 * S, Some((pid, r1, 6 * S))), []);
        assert_eq!(c.live_run(), None);
        // Restarted by systemd: a new run, live again.
        let r2 = RunId(222);
        assert_eq!(
            c.observe(8 * S, Some((11, r2, 8 * S))),
            [
                CoreNote::Restarted {
                    pid: 11,
                    old: r1,
                    new: r2
                },
                CoreNote::Live { pid: 11, run: r2 }
            ]
        );
        assert_eq!(c.live_run(), Some(r2));
    }
}
