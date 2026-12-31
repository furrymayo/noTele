//! The RT monitor (D-075, review round 1 of card t_91918edb): one
//! non-real-time thread per process (the video core's `notele-rtw`, the
//! render's `notele-render-w`) that knows every real-time grant the process
//! asked for, keeps checking that each is still held, and says so in one
//! report ([`RtReport`]) and in the log.
//!
//! - **Own threads** (the core's `notele-cap`, `notele-mix`, `notele-out`;
//!   the render's frame thread) ask for their scheduling themselves, then
//!   register their thread id and outcome in a preallocated slot
//!   ([`RtSlots::register`]): one `OnceLock` per slot, written once before
//!   the thread marks itself real-time, so no lock is ever shared with
//!   non-real-time code and nothing is allocated after the registration.
//! - **External threads** (threads of this process it does not create: the
//!   NDI receiver's, the GPU driver's) are found by name in
//!   `/proc/self/task` on every pass ([`PERIOD`]). Only names from an
//!   allowlist are accepted ([`CORE_INPUT_THREADS`],
//!   [`RENDER_DRIVER_THREADS`]); a name starting [`RESERVED_PREFIX`] is
//!   never selected, nor the monitor's own thread, nor the process's main
//!   thread (tid == pid), whatever the configuration says. Each
//!   `SCHED_OTHER` match is asked for `SCHED_RR` from `rtkit`; a refused
//!   thread that still exists is asked again after [`RETRY_AFTER`], one
//!   that ended during the request is `exited`, not refused, and a new
//!   thread of a known name (a reconnect) is asked as well.
//! - **Verification**: every pass reads each granted thread's policy and
//!   real-time priority back from `/proc/self/task/<tid>/stat` and marks it
//!   `lost` when it no longer runs what was granted (`rtkit`'s canary can
//!   demote; so can anything else). A lost grant is asked again after
//!   [`RETRY_AFTER`], like a refused one (own threads through `rtkit`
//!   only): the canary demotes every real-time thread when it sees
//!   starvation and keeps granting afterwards, so waiting for a restart
//!   would cost the core a video gap to air again. The process stays
//!   `incomplete` until the regrant.
//! - **Own threads that end**: an own thread that exits while the process
//!   runs is a protected thread gone, and the process is `incomplete`; one
//!   that marked the end of its run first ([`RtSlots::ended`]: the end of
//!   the input, a stop) is not.
//! - **Names** never seen within [`FIRST_SEEN_WITHIN`] of the monitor's
//!   start are `missing` (a requested name never found is a failure);
//!   before that they are `pending` and the process is `starting`. A name
//!   seen before whose threads are all gone is one `exited` entry (tid 0,
//!   `gone since <s> s`, the time after the monitor's start it was last
//!   seen) that leaves the state alone: no thread runs without its grant
//!   (an NDI source outage removes `ndir:conn`, and that is an input
//!   outage, not a loss of protection). A thread of it that reappears is
//!   asked at once.
//! - **Failed observations** (F1 of the PR #59 re-review): only a thread
//!   positively gone ([`crate::rtkit::thread_gone`]: `ENOENT`, `ESRCH`)
//!   has ended. A thread listing, a read-back or an existence check that
//!   fails for another reason (`EMFILE`, `EIO`...) keeps every tracked
//!   thread and every refusal or loss, and turns a grant into
//!   `unverified` (a bad outcome) until a read proves it again; each
//!   error text is logged once.
//!
//! The process's state is `off` (nothing requested), `starting`, `complete`
//! (every requested grant held) or `incomplete` (any missing, refused,
//! lost or unverified, or an own thread gone). It is never `complete` while a requested thread lacks its grant.
//! The monitor logs every per-thread and per-process transition once, with
//! the stable prefixes `<process>: rt: thread ...` and `<process>: rt:
//! state ...`, and repeats an `incomplete` state every [`REMINDER_EVERY`].
//!
//! It also re-arms `RLIMIT_RTTIME` on every pass (a `SIGXCPU` leaves the
//! soft limit 1 s higher), reports the `SIGXCPU` count, and drives the
//! qualification fault injection ([`FaultCell`]).
//!
//! The operating-system side is behind [`RtSys`] ([`OsRt`] on a host,
//! [`fake::FakeRt`] in tests), so every rule above is tested without
//! `rtkit`.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::rtkit::Task;
use crate::wire::{Reader, Wire, WireError, Writer};

/// How often the monitor looks.
pub const PERIOD: Duration = Duration::from_millis(500);
/// A requested name not seen this long after the monitor started is
/// `missing`.
pub const FIRST_SEEN_WITHIN: Duration = Duration::from_secs(10);
/// A refused thread that still exists is asked again after this long
/// (`rtkit`'s default burst window, `ActionsBurstSec`).
pub const RETRY_AFTER: Duration = Duration::from_secs(20);
/// A persisting `incomplete` state is logged again this often.
pub const REMINDER_EVERY: Duration = Duration::from_secs(60);
/// A subscriber ([`RtMonitor::start`]) gets the report on change and at
/// least this often.
pub const SEND_EVERY: Duration = Duration::from_secs(1);
/// Most thread entries in a report.
pub const MAX_THREADS: usize = 32;
/// Longest entry detail in a report, in bytes.
pub const MAX_DETAIL: usize = 200;

/// The core's eligible `[rt] input_threads` (D-075): the NDI receiver's
/// threads that carry the frames to the core, each measured with a small,
/// bounded CPU use. Nothing else is accepted.
pub const CORE_INPUT_THREADS: &[&str] = &["ndir:video", "ndisrc:src", "ndir:conn"];
/// The render's eligible `--rt-thread` names (D-075): the NVIDIA Vulkan
/// driver threads its frame loop waits on, each measured under a
/// millisecond a frame.
pub const RENDER_DRIVER_THREADS: &[&str] = &["[vkps] Update", "[vkrt] Analysis"];
/// Every thread the engine names itself starts with this; such a thread is
/// never selected by name (its own threads register instead).
pub const RESERVED_PREFIX: &str = "notele";

const SCHED_FIFO: u32 = 1;
const SCHED_RR: u32 = 2;

/// Checks one requested external thread name against `allow`: the error
/// names the eligible threads and says how one is added.
pub fn check_eligible(name: &str, allow: &[&str]) -> Result<(), String> {
    if name.starts_with(RESERVED_PREFIX) {
        return Err(format!(
            "{name:?} is reserved: threads named {RESERVED_PREFIX}* are the engine's own and are never \
             given real-time scheduling by name (D-075)"
        ));
    }
    if allow.contains(&name) {
        return Ok(());
    }
    Err(format!(
        "{name:?} is not an eligible thread; eligible: {} (D-075: only threads measured with a small, \
         bounded CPU use; adding one needs a measurement and a code change)",
        allow
            .iter()
            .map(|n| format!("{n:?}"))
            .collect::<Vec<_>>()
            .join(", ")
    ))
}

// ---- the report -------------------------------------------------------------

/// The scheduling policy a process asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    None,
    Fifo,
    Rtkit,
}

impl Policy {
    pub fn as_str(self) -> &'static str {
        match self {
            Policy::None => "none",
            Policy::Fifo => "fifo",
            Policy::Rtkit => "rtkit",
        }
    }
    fn code(self) -> u8 {
        match self {
            Policy::None => 0,
            Policy::Fifo => 1,
            Policy::Rtkit => 2,
        }
    }
    fn from_code(c: u8) -> Option<Policy> {
        Some(match c {
            0 => Policy::None,
            1 => Policy::Fifo,
            2 => Policy::Rtkit,
            _ => return None,
        })
    }
    /// The kernel policy number a grant of this policy runs.
    fn kernel(self) -> Option<u32> {
        match self {
            Policy::None => None,
            Policy::Fifo => Some(SCHED_FIFO),
            Policy::Rtkit => Some(SCHED_RR),
        }
    }
}

/// A process's real-time state (module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    Off,
    Starting,
    Complete,
    Incomplete,
}

impl State {
    pub fn as_str(self) -> &'static str {
        match self {
            State::Off => "off",
            State::Starting => "starting",
            State::Complete => "complete",
            State::Incomplete => "incomplete",
        }
    }
    fn code(self) -> u8 {
        match self {
            State::Off => 0,
            State::Starting => 1,
            State::Complete => 2,
            State::Incomplete => 3,
        }
    }
    fn from_code(c: u8) -> Option<State> {
        Some(match c {
            0 => State::Off,
            1 => State::Starting,
            2 => State::Complete,
            3 => State::Incomplete,
            _ => return None,
        })
    }
}

/// One thread's outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Runs what was asked for.
    Granted,
    /// Asked and refused (or a requested pin or memory lock failed).
    Refused,
    /// Never seen in time, or gone too long.
    Missing,
    /// Was granted, no longer runs it.
    Lost,
    /// The thread ended (during its request, or later).
    Exited,
    /// Not seen or not registered yet, inside its window.
    Pending,
    /// Its grant could not be checked: the thread listing, or the read of
    /// its scheduling, failed for a reason other than the thread's end
    /// (`EMFILE`, `EIO`...). Not known to hold, so the process is
    /// `incomplete` until a successful read proves the grant again (D-075,
    /// PR #59 re-review F1).
    Unverified,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Outcome::Granted => "granted",
            Outcome::Refused => "refused",
            Outcome::Missing => "missing",
            Outcome::Lost => "lost",
            Outcome::Exited => "exited",
            Outcome::Pending => "pending",
            Outcome::Unverified => "unverified",
        }
    }
    fn code(self) -> u8 {
        match self {
            Outcome::Granted => 0,
            Outcome::Refused => 1,
            Outcome::Missing => 2,
            Outcome::Lost => 3,
            Outcome::Exited => 4,
            Outcome::Pending => 5,
            Outcome::Unverified => 6,
        }
    }
    fn from_code(c: u8) -> Option<Outcome> {
        Some(match c {
            0 => Outcome::Granted,
            1 => Outcome::Refused,
            2 => Outcome::Missing,
            3 => Outcome::Lost,
            4 => Outcome::Exited,
            5 => Outcome::Pending,
            6 => Outcome::Unverified,
            _ => return None,
        })
    }
    /// Makes the process `incomplete`.
    pub fn is_bad(self) -> bool {
        matches!(
            self,
            Outcome::Refused | Outcome::Missing | Outcome::Lost | Outcome::Unverified
        )
    }
}

/// One requested thread in a report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadReport {
    pub name: String,
    /// 0 = not found (not registered, not seen).
    pub tid: u64,
    /// The wanted priority (0 = no scheduling asked, a pin or lock only).
    pub want: u32,
    pub outcome: Outcome,
    /// At most [`MAX_DETAIL`] bytes.
    pub detail: String,
}

/// What one process's real-time setup came to (`RT_STATUS`, `RENDER_RT`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RtReport {
    pub policy: Policy,
    /// The go-live posture: this report must be `complete` before TAKE.
    pub required: bool,
    pub state: State,
    /// At most [`MAX_THREADS`].
    pub threads: Vec<ThreadReport>,
    /// `SIGXCPU` signals counted in this process.
    pub xcpu: u64,
    /// Changes of `state` since the monitor started.
    pub transitions: u64,
}

impl RtReport {
    /// Nothing requested.
    pub fn off() -> RtReport {
        RtReport {
            policy: Policy::None,
            required: false,
            state: State::Off,
            threads: Vec::new(),
            xcpu: 0,
            transitions: 0,
        }
    }

    /// One line: the counts by outcome and the threads that lack their grant.
    pub fn summary(&self) -> String {
        let n = |o: Outcome| self.threads.iter().filter(|t| t.outcome == o).count();
        let mut s = format!(
            "policy {}, {}; {} granted",
            self.policy.as_str(),
            if self.required {
                "required"
            } else {
                "not required"
            },
            n(Outcome::Granted)
        );
        for o in [
            Outcome::Refused,
            Outcome::Lost,
            Outcome::Unverified,
            Outcome::Missing,
            Outcome::Pending,
            Outcome::Exited,
        ] {
            if n(o) > 0 {
                s.push_str(&format!(", {} {}", n(o), o.as_str()));
            }
        }
        let bad: Vec<String> = self
            .threads
            .iter()
            .filter(|t| t.outcome.is_bad() || t.outcome == Outcome::Exited)
            .map(|t| format!("{} tid {} {}", t.name, t.tid, t.outcome.as_str()))
            .collect();
        if !bad.is_empty() {
            s.push_str(&format!(" ({})", bad.join(", ")));
        }
        s
    }
}

/// `s` cut to at most `max` bytes at a character boundary.
fn clip(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

impl Wire for ThreadReport {
    fn encode(&self, w: &mut Writer) {
        w.str(&self.name)
            .u64(self.tid)
            .u32(self.want)
            .u8(self.outcome.code())
            .str(clip(&self.detail, MAX_DETAIL));
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let name = r.string()?;
        let tid = r.u64()?;
        let want = r.u32()?;
        let c = r.u8()?;
        let outcome = Outcome::from_code(c).ok_or(WireError::BadTag {
            what: "rt outcome",
            tag: c,
        })?;
        let detail = r.string()?;
        if detail.len() > MAX_DETAIL {
            return Err(WireError::TooLong(detail.len() as u32));
        }
        Ok(ThreadReport {
            name,
            tid,
            want,
            outcome,
            detail,
        })
    }
    const MIN_BYTES: usize = 4 + 8 + 4 + 1 + 4;
}

impl Wire for RtReport {
    fn encode(&self, w: &mut Writer) {
        let n = self.threads.len().min(MAX_THREADS);
        w.u8(self.policy.code())
            .bool(self.required)
            .u8(self.state.code())
            .count(n);
        for t in &self.threads[..n] {
            t.encode(w);
        }
        w.u64(self.xcpu).u64(self.transitions);
    }
    fn decode(r: &mut Reader<'_>) -> Result<Self, WireError> {
        let c = r.u8()?;
        let policy = Policy::from_code(c).ok_or(WireError::BadTag {
            what: "rt policy",
            tag: c,
        })?;
        let required = r.bool()?;
        let c = r.u8()?;
        let state = State::from_code(c).ok_or(WireError::BadTag {
            what: "rt state",
            tag: c,
        })?;
        let threads: Vec<ThreadReport> = r.get()?;
        if threads.len() > MAX_THREADS {
            return Err(WireError::TooLong(threads.len() as u32));
        }
        Ok(RtReport {
            policy,
            required,
            state,
            threads,
            xcpu: r.u64()?,
            transitions: r.u64()?,
        })
    }
    const MIN_BYTES: usize = 3 + 4 + 16;
}

// ---- fault injection (qualification only) ----------------------------------

/// The refusal of a fault setting by a build without the `fault-inject`
/// feature.
pub const FAULT_FEATURE_REFUSAL: &str =
    "needs a build with --features fault-inject (qualification only, never a show build)";

/// What an injected fault does on its real-time thread.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultMode {
    /// A busy loop of `ms` with no system call (vDSO clock reads only).
    Spin,
    /// One blocking sleep of `ms`.
    Sleep,
    /// Spin `ms`, sleep 1 ms, again, until `for_ms` has passed.
    Duty,
}

impl FaultMode {
    pub fn as_str(self) -> &'static str {
        match self {
            FaultMode::Spin => "spin",
            FaultMode::Sleep => "sleep",
            FaultMode::Duty => "duty",
        }
    }
}

/// `<spin|sleep|duty>:<ms>[:<for_ms>]` (`for_ms` for `duty` only, and
/// needed there).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FaultSpec {
    pub mode: FaultMode,
    pub ms: u64,
    pub for_ms: Option<u64>,
}

/// Longest `ms` of a fault.
pub const FAULT_MS_MAX: u64 = 10_000;
/// Longest `for_ms` of a duty fault.
pub const FAULT_FOR_MS_MAX: u64 = 600_000;

impl FaultSpec {
    pub fn parse(s: &str) -> Result<FaultSpec, String> {
        let parts: Vec<&str> = s.split(':').collect();
        let num = |p: &str, what: &str, max: u64| -> Result<u64, String> {
            match p.parse::<u64>() {
                Ok(v) if (1..=max).contains(&v) => Ok(v),
                _ => Err(format!("{s:?}: {what} must be a whole number 1..={max}")),
            }
        };
        let mode = match parts.first().copied() {
            Some("spin") => FaultMode::Spin,
            Some("sleep") => FaultMode::Sleep,
            Some("duty") => FaultMode::Duty,
            _ => {
                return Err(format!("{s:?}: expected <spin|sleep|duty>:<ms>[:<for_ms>]"));
            }
        };
        let ms = num(parts.get(1).copied().unwrap_or(""), "ms", FAULT_MS_MAX)?;
        let for_ms = match (mode, parts.get(2)) {
            (FaultMode::Duty, Some(p)) => Some(num(p, "for_ms", FAULT_FOR_MS_MAX)?),
            (FaultMode::Duty, None) => return Err(format!("{s:?}: duty needs :<for_ms>")),
            (_, Some(_)) => return Err(format!("{s:?}: for_ms is for duty only")),
            (_, None) => None,
        };
        if parts.len() > 3 {
            return Err(format!("{s:?}: too many fields"));
        }
        Ok(FaultSpec { mode, ms, for_ms })
    }
}

impl fmt::Display for FaultSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.mode.as_str(), self.ms)?;
        if let Some(t) = self.for_ms {
            write!(f, ":{t}")?;
        }
        Ok(())
    }
}

/// The core's `[fault] rt`: `<cap|mix|out>:<spec>`, as the thread's name
/// and the spec.
pub fn parse_core_fault(s: &str) -> Result<(&'static str, FaultSpec), String> {
    let (t, rest) = s.split_once(':').ok_or_else(|| {
        format!("{s:?}: expected <cap|mix|out>:<spin|sleep|duty>:<ms>[:<for_ms>]")
    })?;
    let thread = match t {
        "cap" => "notele-cap",
        "mix" => "notele-mix",
        "out" => "notele-out",
        _ => return Err(format!("{s:?}: the thread is cap, mix or out")),
    };
    Ok((thread, FaultSpec::parse(rest)?))
}

/// Checks a fault trigger path: absolute.
pub fn check_trigger(p: &Path) -> Result<(), String> {
    if p.is_absolute() {
        Ok(())
    } else {
        Err(format!("{}: must be an absolute path", p.display()))
    }
}

/// One armed-or-not fault, shared by the monitor (which arms it) and the
/// real-time thread (which runs it). The thread calls [`FaultCell::poll`]
/// once per loop iteration: one atomic read while it is not armed.
#[derive(Debug)]
pub struct FaultCell {
    spec: FaultSpec,
    armed: AtomicBool,
    start_ns: AtomicU64,
    end_ns: AtomicU64,
}

impl FaultCell {
    pub fn new(spec: FaultSpec) -> Arc<FaultCell> {
        Arc::new(FaultCell {
            spec,
            armed: AtomicBool::new(false),
            start_ns: AtomicU64::new(0),
            end_ns: AtomicU64::new(0),
        })
    }
    pub fn spec(&self) -> FaultSpec {
        self.spec
    }
    pub fn arm(&self) {
        self.armed.store(true, Ordering::Release);
    }
    /// `(start_ns, end_ns)` of the last run, `CLOCK_MONOTONIC`; `end_ns`
    /// 0 = none finished.
    pub fn last_run(&self) -> (u64, u64) {
        (
            self.start_ns.load(Ordering::Acquire),
            self.end_ns.load(Ordering::Acquire),
        )
    }
    /// On the real-time thread, once per loop iteration: runs the fault
    /// once when armed.
    pub fn poll(&self) {
        if self.armed.load(Ordering::Relaxed) && self.armed.swap(false, Ordering::AcqRel) {
            self.run();
        }
    }
    fn run(&self) {
        let ms_ns = self.spec.ms.saturating_mul(1_000_000);
        let t0 = crate::sys::now().0;
        self.start_ns.store(t0, Ordering::Release);
        let spin_until = |end: u64| {
            while crate::sys::now().0 < end {
                std::hint::spin_loop();
            }
        };
        match self.spec.mode {
            FaultMode::Spin => spin_until(t0.saturating_add(ms_ns)),
            FaultMode::Sleep => std::thread::sleep(Duration::from_nanos(ms_ns)),
            FaultMode::Duty => {
                let end =
                    t0.saturating_add(self.spec.for_ms.unwrap_or(0).saturating_mul(1_000_000));
                while crate::sys::now().0 < end {
                    spin_until(crate::sys::now().0.saturating_add(ms_ns).min(end));
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
        self.end_ns
            .store(crate::sys::now().0.max(1), Ordering::Release);
    }
}

/// A configured fault: what, on which thread, and the trigger file the
/// monitor arms it on (one shot: it removes the file).
#[derive(Clone, Debug)]
pub struct Fault {
    pub cell: Arc<FaultCell>,
    pub thread: String,
    pub trigger: PathBuf,
}

// ---- the operating-system side ----------------------------------------------

/// What the monitor needs from the host (module docs). `&self` methods, so
/// one backend is shared by the monitor and the threads that register.
pub trait RtSys: Send + Sync {
    fn pid(&self) -> u64;
    /// The calling thread's id; `None` when the host cannot say.
    fn current_tid(&self) -> Option<u64>;
    /// This process's threads.
    fn tasks(&self) -> io::Result<Vec<Task>>;
    /// Thread `tid`'s `(policy, rt_priority)`; `NotFound` (or `ESRCH`,
    /// [`crate::rtkit::thread_gone`]) when it is gone, any other error when
    /// it could not be read.
    fn sched_of(&self, tid: u64) -> io::Result<(u32, u32)>;
    /// `Ok(false)` only when the thread is positively gone; an error when
    /// that could not be checked.
    fn tid_exists(&self, tid: u64) -> io::Result<bool>;
    /// Asks `rtkit` for `SCHED_RR` at `priority` for thread `tid`
    /// (`RLIMIT_RTTIME` ensured first).
    fn request(&self, tid: u64, priority: u32) -> io::Result<()>;
    /// The calling thread asks `rtkit` for itself and reads it back.
    fn make_current_realtime(&self, priority: u32) -> io::Result<()>;
    /// A monotonic clock.
    fn now(&self) -> Duration;
    /// Ensures `RLIMIT_RTTIME`; `true` when it had to set it.
    fn ensure_rt_time(&self) -> io::Result<bool>;
    fn xcpu_count(&self) -> u64;
    /// Removes `path` if it exists: `true` when it did (a fault trigger).
    fn take_trigger(&self, path: &Path) -> io::Result<bool>;
    /// One log line (stderr, the journal).
    fn log(&self, line: &str);
}

/// The host: `/proc`, `rtkit`, `setrlimit`, stderr.
#[derive(Clone, Copy, Debug, Default)]
pub struct OsRt;

impl RtSys for OsRt {
    fn pid(&self) -> u64 {
        u64::from(std::process::id())
    }
    fn current_tid(&self) -> Option<u64> {
        crate::sys::current_thread_id().ok()
    }
    fn tasks(&self) -> io::Result<Vec<Task>> {
        crate::rtkit::own_threads()
    }
    fn sched_of(&self, tid: u64) -> io::Result<(u32, u32)> {
        crate::rtkit::thread_sched(tid)
    }
    fn tid_exists(&self, tid: u64) -> io::Result<bool> {
        if !cfg!(target_os = "linux") {
            // No `/proc`: no rtkit either, every own request was refused.
            return Ok(false);
        }
        match std::fs::symlink_metadata(format!("/proc/self/task/{tid}")) {
            Ok(_) => Ok(true),
            Err(e) if crate::rtkit::thread_gone(&e) => Ok(false),
            Err(e) => Err(e),
        }
    }
    fn request(&self, tid: u64, priority: u32) -> io::Result<()> {
        crate::rtkit::request_realtime(tid, priority)
    }
    fn make_current_realtime(&self, priority: u32) -> io::Result<()> {
        crate::rtkit::make_current_thread_realtime(priority)
    }
    fn now(&self) -> Duration {
        Duration::from_nanos(crate::sys::now().0)
    }
    fn ensure_rt_time(&self) -> io::Result<bool> {
        crate::rtkit::ensure_rt_time()
    }
    fn xcpu_count(&self) -> u64 {
        crate::sys::xcpu_count()
    }
    fn take_trigger(&self, path: &Path) -> io::Result<bool> {
        match std::fs::remove_file(path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        }
    }
    fn log(&self, line: &str) {
        eprintln!("{line}");
    }
}

// ---- the monitor ------------------------------------------------------------

/// One own thread the monitor expects to register.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnSpec {
    pub name: String,
    /// Its priority (0 when only a pin or memory lock is asked).
    pub want: u32,
}

/// What an own thread registers once, before its steady loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnReg {
    pub tid: u64,
    /// The scheduling was granted (or not asked).
    pub sched_ok: bool,
    /// The pin and the memory lock were applied (or not asked).
    pub others_ok: bool,
    /// What the setup said (`rtkit rr ok; pin not requested; ...`).
    pub detail: String,
}

/// What a monitor watches.
#[derive(Clone, Debug)]
pub struct MonitorConfig {
    /// The process name the log lines start with (`notele-video`).
    pub prefix: &'static str,
    /// The monitor thread's name.
    pub thread_name: String,
    pub policy: Policy,
    pub required: bool,
    pub own: Vec<OwnSpec>,
    /// Allowlisted external names (checked by the caller's configuration
    /// and again here: a reserved name is dropped).
    pub external: Vec<String>,
    /// The external threads' priority.
    pub external_want: u32,
    pub fault: Option<Fault>,
}

#[derive(Debug)]
struct OwnState {
    reg: Option<OwnReg>,
    outcome: Outcome,
    detail: String,
    asked_at: Duration,
    /// The scheduling can be asked again by the monitor (it alone was
    /// refused, or the grant was lost).
    sched_retry: bool,
    /// The thread marked its end ([`RtSlots::ended`]) before it exited:
    /// the end of the run, not a lost thread.
    ended_ok: bool,
}

#[derive(Debug)]
struct TidState {
    tid: u64,
    outcome: Outcome,
    detail: String,
    asked_at: Duration,
}

#[derive(Debug)]
struct NameState {
    name: String,
    last_seen: Option<Duration>,
    tids: Vec<TidState>,
}

/// The monitor's rules, one [`Monitor::pass`] at a time (the thread of
/// [`RtMonitor`] calls it every [`PERIOD`]; the tests call it with a fake
/// clock).
#[derive(Debug)]
pub struct Monitor {
    cfg: MonitorConfig,
    pid: u64,
    /// The monitor thread's own id: never selected.
    me: Option<u64>,
    start: Duration,
    own: Vec<OwnState>,
    names: Vec<NameState>,
    last: RtReport,
    state_since: Duration,
    reminded_at: Duration,
    xcpu: u64,
    fault_logged: u64,
    errors_logged: Vec<String>,
    /// The last thread listing failed (its error): every external entry is
    /// `unverified` until a listing succeeds again.
    listing_error: Option<String>,
    /// No pass has run yet (the first logs the state it starts in).
    first: bool,
}

impl Monitor {
    /// A monitor whose windows start at `now`; `me` is the thread that
    /// will call [`Monitor::pass`].
    pub fn new(cfg: MonitorConfig, pid: u64, me: Option<u64>, now: Duration) -> Monitor {
        let own = cfg
            .own
            .iter()
            .map(|_| OwnState {
                reg: None,
                sched_retry: false,
                ended_ok: false,
                outcome: Outcome::Pending,
                detail: "not registered yet".to_owned(),
                asked_at: now,
            })
            .collect();
        let mut names: Vec<NameState> = Vec::new();
        for n in &cfg.external {
            if n.starts_with(RESERVED_PREFIX) || names.iter().any(|m| &m.name == n) {
                continue;
            }
            names.push(NameState {
                name: n.clone(),
                last_seen: None,
                tids: Vec::new(),
            });
        }
        let mut m = Monitor {
            cfg,
            pid,
            me,
            start: now,
            own,
            names,
            last: RtReport::off(),
            state_since: now,
            reminded_at: now,
            xcpu: 0,
            fault_logged: 0,
            errors_logged: Vec::new(),
            listing_error: None,
            first: true,
        };
        m.last = m.snapshot(now, Vec::new(), 0);
        m.last.transitions = 0;
        m
    }

    /// The newest report.
    pub fn report(&self) -> &RtReport {
        &self.last
    }

    fn line(&self, sys: &dyn RtSys, what: &str) {
        sys.log(&format!("{}: rt: {what}", self.cfg.prefix));
    }

    /// Logs `e` once (until a different error comes).
    fn error_once(&mut self, sys: &dyn RtSys, key: &str, e: &str) {
        let k = format!("{key}: {e}");
        if !self.errors_logged.contains(&k) {
            self.line(sys, &k);
            if self.errors_logged.len() >= 16 {
                self.errors_logged.remove(0);
            }
            self.errors_logged.push(k);
        }
    }

    /// One pass: limits, own threads, external threads, the fault, then the
    /// report and its log lines. Returns the report.
    pub fn pass(&mut self, sys: &dyn RtSys, regs: &[OnceLock<OwnReg>]) -> &RtReport {
        self.pass_with(sys, regs, &[])
    }

    /// [`Monitor::pass`] with the own threads' end marks ([`RtSlots::ended`]).
    pub fn pass_with(
        &mut self,
        sys: &dyn RtSys,
        regs: &[OnceLock<OwnReg>],
        ended: &[AtomicBool],
    ) -> &RtReport {
        let now = sys.now();
        if self.cfg.policy == Policy::Rtkit {
            match sys.ensure_rt_time() {
                Ok(true) if now > self.start => self.line(
                    sys,
                    &format!(
                        "limit: RLIMIT_RTTIME re-armed to soft {} ms, hard {} ms",
                        crate::rtkit::RT_TIME_SOFT_US / 1000,
                        crate::rtkit::RT_TIME_HARD_US / 1000
                    ),
                ),
                Ok(_) => {}
                Err(e) => self.error_once(sys, "limit", &e.to_string()),
            }
        }
        let xcpu = sys.xcpu_count();
        if xcpu != self.xcpu {
            self.xcpu = xcpu;
            self.line(
                sys,
                &format!(
                    "xcpu count {xcpu}: a real-time thread ran {} ms without blocking (soft RLIMIT_RTTIME); \
                     the kernel kills the process at {} ms",
                    crate::rtkit::RT_TIME_SOFT_US / 1000,
                    crate::rtkit::RT_TIME_HARD_US / 1000
                ),
            );
        }
        self.own_pass(sys, regs, ended, now);
        let exited = self.external_pass(sys, now);
        self.fault_pass(sys);
        let report = self.snapshot(now, exited, xcpu);
        self.log_transitions(sys, &report, now);
        self.last = report;
        &self.last
    }

    fn own_pass(
        &mut self,
        sys: &dyn RtSys,
        regs: &[OnceLock<OwnReg>],
        ended: &[AtomicBool],
        now: Duration,
    ) {
        let kernel = self.cfg.policy.kernel();
        let mut errors: Vec<(&'static str, String)> = Vec::new();
        for (i, st) in self.own.iter_mut().enumerate() {
            let want = self.cfg.own.get(i).map_or(0, |s| s.want);
            if st.reg.is_none() {
                match regs.get(i).and_then(OnceLock::get) {
                    Some(r) => {
                        st.outcome = if r.sched_ok && r.others_ok {
                            Outcome::Granted
                        } else {
                            Outcome::Refused
                        };
                        st.detail = r.detail.clone();
                        st.asked_at = now;
                        st.sched_retry = !r.sched_ok && r.others_ok;
                        st.reg = Some(r.clone());
                    }
                    None => {
                        if now.saturating_sub(self.start) >= FIRST_SEEN_WITHIN {
                            st.outcome = Outcome::Missing;
                            st.detail = format!(
                                "did not register within {} s",
                                FIRST_SEEN_WITHIN.as_secs()
                            );
                        }
                        continue;
                    }
                }
            }
            let Some(reg) = st.reg.clone() else { continue };
            if st.outcome == Outcome::Exited {
                continue;
            }
            // An own thread that ends while the process runs is a lost
            // protected thread (incomplete), unless it marked the end of
            // its run first. Only a thread positively gone has ended; a
            // check that fails leaves its grant unverified (F1).
            let gone = |st: &mut OwnState| {
                st.ended_ok = ended.get(i).is_some_and(|e| e.load(Ordering::Acquire));
                st.outcome = Outcome::Exited;
                st.detail = if st.ended_ok {
                    "ended with the run".to_owned()
                } else {
                    "the thread ended while the process runs: a protected thread is gone".to_owned()
                };
            };
            if reg.tid != 0 {
                match sys.tid_exists(reg.tid) {
                    Ok(true) => {}
                    Ok(false) => {
                        gone(st);
                        continue;
                    }
                    Err(e) => {
                        unverify(st, &format!("the thread check failed ({e})"));
                        errors.push(("thread check failed", e.to_string()));
                        continue;
                    }
                }
            }
            let checks_sched = kernel.is_some() && reg.tid != 0 && want > 0;
            match st.outcome {
                // Every pass reads a grant back; an unverified one is read
                // until a read proves it again (or shows it lost).
                Outcome::Granted | Outcome::Unverified if checks_sched => {
                    let k = kernel.unwrap_or_default();
                    match sys.sched_of(reg.tid) {
                        Ok((p, q)) if p == k && q == want => {
                            if st.outcome == Outcome::Unverified {
                                st.outcome = Outcome::Granted;
                                st.detail = format!("{} (verified again)", reg.detail);
                            }
                        }
                        Ok((p, q)) => {
                            st.outcome = Outcome::Lost;
                            st.asked_at = now;
                            st.sched_retry = true;
                            st.detail = format!(
                                "now runs policy {p} priority {q}, was granted policy {k} priority {want}"
                            );
                        }
                        Err(e) if crate::rtkit::thread_gone(&e) => gone(st),
                        Err(e) => {
                            unverify(st, &format!("the scheduling read-back failed ({e})"));
                            errors.push(("scheduling read-back failed", e.to_string()));
                        }
                    }
                }
                // Nothing to read back (a pin or lock only): the thread
                // check above passed.
                Outcome::Unverified => {
                    st.outcome = Outcome::Granted;
                    st.detail = format!("{} (verified again)", reg.detail);
                }
                // A refused scheduling (and nothing else refused) or a lost
                // grant is asked again by the monitor, through rtkit only:
                // rtkit's canary demotes every real-time thread when it sees
                // starvation and keeps granting afterwards.
                Outcome::Refused | Outcome::Lost
                    if checks_sched
                        && self.cfg.policy == Policy::Rtkit
                        && st.sched_retry
                        && now.saturating_sub(st.asked_at) >= RETRY_AFTER =>
                {
                    st.asked_at = now;
                    let (o, d) = ask(sys, reg.tid, want, None);
                    st.outcome = o;
                    st.detail = if o == Outcome::Granted {
                        format!("{d} (asked again by the monitor)")
                    } else {
                        d
                    };
                }
                _ => {}
            }
        }
        for (key, e) in errors {
            self.error_once(sys, key, &e);
        }
    }

    /// Returns the entries of threads that ended this pass.
    fn external_pass(&mut self, sys: &dyn RtSys, now: Duration) -> Vec<ThreadReport> {
        if self.names.is_empty() {
            return Vec::new();
        }
        let tasks = match sys.tasks() {
            Ok(t) => {
                if let Some(e) = self.listing_error.take() {
                    self.errors_logged
                        .retain(|k| !k.starts_with("thread listing failed"));
                    self.line(sys, &format!("thread listing works again (it failed: {e})"));
                }
                t
            }
            // A listing that cannot be read is not an empty one (F1): every
            // tracked thread is kept with what is known of it, a refusal or
            // a loss stays, a grant is no longer claimed, and nothing is
            // taken as ended until a listing succeeds and shows it gone.
            Err(e) => {
                let e = e.to_string();
                self.error_once(sys, "thread listing failed", &e);
                for n in &mut self.names {
                    for t in &mut n.tids {
                        if matches!(t.outcome, Outcome::Granted | Outcome::Unverified) {
                            t.outcome = Outcome::Unverified;
                            t.detail = format!(
                                "the thread listing failed ({e}): the grant is not verified"
                            );
                        }
                    }
                }
                self.listing_error = Some(e);
                return Vec::new();
            }
        };
        let want = self.cfg.external_want;
        let mut errors: Vec<(&'static str, String)> = Vec::new();
        let mut present: Vec<u64> = Vec::with_capacity(tasks.len());
        for t in &tasks {
            if Some(t.tid) == self.me || t.tid == self.pid || t.name.starts_with(RESERVED_PREFIX) {
                continue;
            }
            let Some(n) = self.names.iter_mut().find(|n| n.name == t.name) else {
                continue;
            };
            n.last_seen = Some(now);
            present.push(t.tid);
            match n.tids.iter_mut().find(|x| x.tid == t.tid) {
                None => {
                    let (outcome, detail) = ask(sys, t.tid, want, Some(t.policy));
                    n.tids.push(TidState {
                        tid: t.tid,
                        outcome,
                        detail,
                        asked_at: now,
                    });
                }
                Some(e) => match e.outcome {
                    // Every pass reads a grant back; an unverified one is
                    // read until a read proves it again (or shows it lost).
                    Outcome::Granted | Outcome::Unverified => match sys.sched_of(t.tid) {
                        Ok((p, q)) if p == SCHED_RR && q == want => {
                            if e.outcome == Outcome::Unverified {
                                e.outcome = Outcome::Granted;
                                e.detail = format!("rr {want} (verified again)");
                            }
                        }
                        Ok((p, q)) => {
                            e.outcome = Outcome::Lost;
                            e.asked_at = now;
                            e.detail =
                                format!("now runs policy {p} priority {q}, was granted rr {want}");
                        }
                        Err(x) if crate::rtkit::thread_gone(&x) => {
                            e.outcome = Outcome::Exited;
                            e.detail = "ended (its scheduling read-back found it gone)".to_owned();
                        }
                        Err(x) => {
                            e.outcome = Outcome::Unverified;
                            e.detail = format!(
                                "the scheduling read-back failed ({x}): the grant is not verified"
                            );
                            errors.push(("scheduling read-back failed", x.to_string()));
                        }
                    },
                    // A refused thread, or a lost grant (rtkit's canary
                    // demotes on starvation and grants again afterwards).
                    Outcome::Refused | Outcome::Lost
                        if now.saturating_sub(e.asked_at) >= RETRY_AFTER =>
                    {
                        let (o, d) = ask(sys, t.tid, want, Some(t.policy));
                        e.outcome = o;
                        e.detail = d;
                        e.asked_at = now;
                    }
                    _ => {}
                },
            }
        }
        let mut exited = Vec::new();
        for n in &mut self.names {
            n.tids.retain(|e| {
                let keep = present.contains(&e.tid) && e.outcome != Outcome::Exited;
                if !keep {
                    exited.push(ThreadReport {
                        name: n.name.clone(),
                        tid: e.tid,
                        want,
                        outcome: Outcome::Exited,
                        detail: if e.outcome == Outcome::Exited {
                            e.detail.clone()
                        } else {
                            format!("the thread ended (was {})", e.outcome.as_str())
                        },
                    });
                }
                keep
            });
        }
        for (key, e) in errors {
            self.error_once(sys, key, &e);
        }
        exited
    }

    fn fault_pass(&mut self, sys: &dyn RtSys) {
        let Some(f) = self.cfg.fault.clone() else {
            return;
        };
        match sys.take_trigger(&f.trigger) {
            Ok(true) => {
                f.cell.arm();
                self.line(
                    sys,
                    &format!(
                        "fault: armed {} on {} (trigger {} removed)",
                        f.cell.spec(),
                        f.thread,
                        f.trigger.display()
                    ),
                );
            }
            Ok(false) => {}
            Err(e) => self.error_once(sys, "fault: trigger", &e.to_string()),
        }
        let (start, end) = f.cell.last_run();
        if end != 0 && end != self.fault_logged {
            self.fault_logged = end;
            let s = f.cell.spec();
            self.line(
                sys,
                &format!(
                    "fault: ran {} {} ms on {}: start_ns {start} end_ns {end}",
                    s.mode.as_str(),
                    s.ms,
                    f.thread
                ),
            );
        }
    }

    fn snapshot(&self, now: Duration, exited: Vec<ThreadReport>, xcpu: u64) -> RtReport {
        let mut threads = Vec::new();
        for (st, spec) in self.own.iter().zip(&self.cfg.own) {
            threads.push(ThreadReport {
                name: spec.name.clone(),
                tid: st.reg.as_ref().map_or(0, |r| r.tid),
                want: spec.want,
                outcome: st.outcome,
                detail: clip(&st.detail, MAX_DETAIL).to_owned(),
            });
        }
        let want = self.cfg.external_want;
        for n in &self.names {
            if n.tids.is_empty() {
                let (outcome, detail) = match (&self.listing_error, n.last_seen) {
                    // No listing: whether a thread of this name runs, and
                    // without its grant, is not known (F1).
                    (Some(e), _) => (
                        Outcome::Unverified,
                        format!(
                            "the thread listing failed ({e}): whether a thread of this name runs is not known"
                        ),
                    ),
                    (None, None) if now.saturating_sub(self.start) < FIRST_SEEN_WITHIN => (
                        Outcome::Pending,
                        format!(
                            "not seen yet (missing after {} s)",
                            FIRST_SEEN_WITHIN.as_secs()
                        ),
                    ),
                    (None, None) => (
                        Outcome::Missing,
                        format!(
                            "no thread of this name within {} s of the start",
                            FIRST_SEEN_WITHIN.as_secs()
                        ),
                    ),
                    // Seen, and every thread of it gone (an NDI source
                    // outage removes `ndir:conn`): nothing runs without
                    // protection, so the process is not held back by it.
                    // The time is when it was last seen, after the
                    // monitor's start, so the entry does not change while
                    // it stays gone. Only a listing that was read shows
                    // a name gone.
                    (None, Some(t)) => (
                        Outcome::Exited,
                        format!(
                            "gone since {:.1} s; asked again when it reappears",
                            t.saturating_sub(self.start).as_secs_f64()
                        ),
                    ),
                };
                threads.push(ThreadReport {
                    name: n.name.clone(),
                    tid: 0,
                    want,
                    outcome,
                    detail,
                });
            }
            let mut tids: Vec<&TidState> = n.tids.iter().collect();
            tids.sort_by_key(|e| e.tid);
            for e in tids {
                threads.push(ThreadReport {
                    name: n.name.clone(),
                    tid: e.tid,
                    want,
                    outcome: e.outcome,
                    detail: clip(&e.detail, MAX_DETAIL).to_owned(),
                });
            }
        }
        threads.extend(exited);
        let own_lost = self
            .own
            .iter()
            .any(|o| o.outcome == Outcome::Exited && !o.ended_ok);
        let state = if self.cfg.own.is_empty() && self.names.is_empty() {
            State::Off
        } else if own_lost || threads.iter().any(|t| t.outcome.is_bad()) {
            State::Incomplete
        } else if threads.iter().any(|t| t.outcome == Outcome::Pending) {
            State::Starting
        } else {
            State::Complete
        };
        threads.truncate(MAX_THREADS);
        RtReport {
            policy: self.cfg.policy,
            required: self.cfg.required,
            state,
            threads,
            xcpu,
            transitions: self.last.transitions + u64::from(state != self.last.state),
        }
    }

    fn log_transitions(&mut self, sys: &dyn RtSys, r: &RtReport, now: Duration) {
        for t in &r.threads {
            let before = self
                .last
                .threads
                .iter()
                .find(|p| p.name == t.name && p.tid == t.tid)
                .map(|p| p.outcome);
            if before != Some(t.outcome) {
                self.line(
                    sys,
                    &format!(
                        "thread {} tid {} {} - {}",
                        t.name,
                        t.tid,
                        t.outcome.as_str(),
                        t.detail
                    ),
                );
            }
        }
        let first = std::mem::take(&mut self.first);
        if r.state != self.last.state || first {
            self.state_since = now;
            self.reminded_at = now;
            self.line(
                sys,
                &format!("state {} - {}", r.state.as_str(), r.summary()),
            );
        } else if r.state == State::Incomplete
            && now.saturating_sub(self.reminded_at) >= REMINDER_EVERY
        {
            self.reminded_at = now;
            self.line(
                sys,
                &format!(
                    "state incomplete - reminder, for {} s: {}",
                    now.saturating_sub(self.state_since).as_secs(),
                    r.summary()
                ),
            );
        }
    }
}

/// A check of `st`'s grant failed (`why`): a grant is no longer claimed
/// (F1). A refusal or a loss stays what it is.
fn unverify(st: &mut OwnState, why: &str) {
    if matches!(st.outcome, Outcome::Granted | Outcome::Unverified) {
        st.outcome = Outcome::Unverified;
        st.detail = format!("{why}: the grant is not verified");
    }
}

/// Asks for one thread: `policy` is what the listing showed (`None`: not
/// known, ask anyway). A thread that already runs a real-time policy is not
/// asked (someone else set it); it counts as granted only if it runs what
/// would have been asked.
fn ask(sys: &dyn RtSys, tid: u64, want: u32, policy: Option<u32>) -> (Outcome, String) {
    if let Some(p) = policy
        && p != 0
    {
        return match sys.sched_of(tid) {
            Ok((SCHED_RR, q)) if q == want => (Outcome::Granted, format!("already rr {want}")),
            Ok((p, q)) => (
                Outcome::Refused,
                format!("already runs policy {p} priority {q}; only SCHED_OTHER threads are asked"),
            ),
            Err(_) => (
                Outcome::Refused,
                format!("already runs policy {p}; only SCHED_OTHER threads are asked"),
            ),
        };
    }
    match sys.request(tid, want) {
        Ok(()) => match sys.sched_of(tid) {
            Ok((SCHED_RR, q)) if q == want => (Outcome::Granted, format!("rr {want}")),
            Ok((p, q)) => (
                Outcome::Refused,
                format!("rtkit answered but the thread runs policy {p} priority {q}"),
            ),
            Err(e) if crate::rtkit::thread_gone(&e) => {
                (Outcome::Exited, "ended right after the grant".to_owned())
            }
            Err(e) => (Outcome::Refused, format!("granted but not read back: {e}")),
        },
        Err(e) if matches!(sys.tid_exists(tid), Ok(false)) => {
            (Outcome::Exited, format!("ended during the request ({e})"))
        }
        Err(e) => (Outcome::Refused, e.to_string()),
    }
}

// ---- the thread -------------------------------------------------------------

struct Shared {
    regs: Vec<OnceLock<OwnReg>>,
    ended: Vec<AtomicBool>,
    latest: Mutex<RtReport>,
    stop: AtomicBool,
    thread: OnceLock<std::thread::Thread>,
    sys: Arc<dyn RtSys>,
    policy: Policy,
}

/// The handle the threads register with and the control paths read from.
#[derive(Clone)]
pub struct RtSlots(Arc<Shared>);

impl fmt::Debug for RtSlots {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RtSlots")
            .field("slots", &self.0.regs.len())
            .finish()
    }
}

impl RtSlots {
    /// The backend, for the own threads' own requests.
    pub fn sys(&self) -> &Arc<dyn RtSys> {
        &self.0.sys
    }

    pub fn policy(&self) -> Policy {
        self.0.policy
    }

    /// Registers own thread `index` (the calling thread): its id is read
    /// here. Call once, before the steady loop; a second call is ignored.
    /// Wakes the monitor, so the outcome is logged at once.
    pub fn register(&self, index: usize, sched_ok: bool, others_ok: bool, detail: String) {
        let tid = self.0.sys.current_tid().unwrap_or(0);
        if let Some(slot) = self.0.regs.get(index) {
            let _ = slot.set(OwnReg {
                tid,
                sched_ok,
                others_ok,
                detail,
            });
        }
        if let Some(t) = self.0.thread.get() {
            t.unpark();
        }
    }

    /// Own thread `index` (the calling thread) ends its run on purpose
    /// (the end of the input, a stop): its exit is not a lost thread. One
    /// atomic store; call right before the thread returns.
    pub fn ended(&self, index: usize) {
        if let Some(e) = self.0.ended.get(index) {
            e.store(true, Ordering::Release);
        }
    }

    /// The newest report (non-real-time readers only).
    pub fn latest(&self) -> RtReport {
        match self.0.latest.lock() {
            Ok(r) => r.clone(),
            Err(p) => p.into_inner().clone(),
        }
    }
}

/// The running monitor thread; stopped and joined on drop.
pub struct RtMonitor {
    slots: RtSlots,
    handle: Option<JoinHandle<()>>,
}

impl RtMonitor {
    /// Starts the monitor thread. `subscriber` gets the report on every
    /// change and at least every [`SEND_EVERY`] (the render's link to
    /// control); a closed subscriber is dropped.
    pub fn start(
        cfg: MonitorConfig,
        sys: Arc<dyn RtSys>,
        subscriber: Option<mpsc::Sender<RtReport>>,
    ) -> io::Result<RtMonitor> {
        let regs = cfg.own.iter().map(|_| OnceLock::new()).collect();
        let ended = cfg.own.iter().map(|_| AtomicBool::new(false)).collect();
        let initial = Monitor::new(cfg.clone(), sys.pid(), None, sys.now())
            .report()
            .clone();
        let shared = Arc::new(Shared {
            regs,
            ended,
            latest: Mutex::new(initial),
            stop: AtomicBool::new(false),
            thread: OnceLock::new(),
            sys,
            policy: cfg.policy,
        });
        let sh = Arc::clone(&shared);
        let handle = std::thread::Builder::new()
            .name(cfg.thread_name.clone())
            .spawn(move || run(cfg, &sh, subscriber))?;
        let _ = shared.thread.set(handle.thread().clone());
        Ok(RtMonitor {
            slots: RtSlots(shared),
            handle: Some(handle),
        })
    }

    pub fn slots(&self) -> RtSlots {
        self.slots.clone()
    }

    /// Stops and joins the thread.
    pub fn stop(mut self) {
        self.finish();
    }

    fn finish(&mut self) {
        self.slots.0.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            h.thread().unpark();
            let _ = h.join();
        }
    }
}

impl Drop for RtMonitor {
    fn drop(&mut self) {
        self.finish();
    }
}

fn run(cfg: MonitorConfig, sh: &Shared, mut subscriber: Option<mpsc::Sender<RtReport>>) {
    let sys = &*sh.sys;
    let mut m = Monitor::new(cfg, sys.pid(), sys.current_tid(), sys.now());
    let mut sent_at: Option<Duration> = None;
    let mut sent: Option<RtReport> = None;
    while !sh.stop.load(Ordering::Acquire) {
        let r = m.pass_with(sys, &sh.regs, &sh.ended).clone();
        if let Ok(mut l) = sh.latest.lock() {
            *l = r.clone();
        }
        if let Some(tx) = &subscriber {
            let now = sys.now();
            let due = sent.as_ref() != Some(&r)
                || sent_at.is_none_or(|t| now.saturating_sub(t) >= SEND_EVERY);
            if due {
                if tx.send(r.clone()).is_err() {
                    subscriber = None;
                }
                sent_at = Some(now);
                sent = Some(r);
            }
        }
        std::thread::park_timeout(PERIOD);
    }
}

// ---- a fake host, for tests -------------------------------------------------

/// A scripted [`RtSys`] for tests (this crate's and the crates that wire
/// the monitor in). Not for production.
pub mod fake {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    /// What the fake host is and what it saw; tests edit it through
    /// [`FakeRt::with`].
    #[derive(Debug, Default)]
    pub struct FakeState {
        pub pid: u64,
        pub tasks: Vec<Task>,
        /// `(policy, rt_priority)` by tid; a listed task without one is
        /// `SCHED_OTHER`.
        pub sched: BTreeMap<u64, (u32, u32)>,
        /// Requests for these tids are refused.
        pub refuse: BTreeSet<u64>,
        /// Every request is refused.
        pub refuse_all: bool,
        /// These threads end during their request (removed, then refused).
        pub vanish_on_request: BTreeSet<u64>,
        /// Every request, `(tid, priority)`.
        pub requests: Vec<(u64, u32)>,
        /// The clock; `None` = real time since the fake was made.
        pub now: Option<Duration>,
        pub lines: Vec<String>,
        pub xcpu: u64,
        pub ensures: u64,
        /// Existing trigger files.
        pub triggers: BTreeSet<PathBuf>,
        /// Tids given to registering threads, by thread.
        pub by_thread: Vec<(std::thread::ThreadId, u64)>,
        pub next_tid: u64,
        /// The calling thread's own request is refused.
        pub refuse_current: bool,
        /// The thread listing fails with this OS error (`EMFILE` = 24).
        pub tasks_error: Option<i32>,
        /// Reading these tids' scheduling fails with this OS error (2
        /// `ENOENT` and 3 `ESRCH` say the thread is gone; others do not).
        pub sched_error: BTreeMap<u64, i32>,
        /// Checking these tids' existence fails with this OS error.
        pub exists_error: BTreeMap<u64, i32>,
    }

    /// The fake host.
    #[derive(Debug)]
    pub struct FakeRt {
        state: Mutex<FakeState>,
        born: std::time::Instant,
    }

    impl FakeRt {
        /// A process `pid` with a manual clock at 0.
        pub fn new(pid: u64) -> Arc<FakeRt> {
            Arc::new(FakeRt {
                state: Mutex::new(FakeState {
                    pid,
                    now: Some(Duration::ZERO),
                    next_tid: pid + 1000,
                    ..FakeState::default()
                }),
                born: std::time::Instant::now(),
            })
        }

        /// Runs `f` on the state.
        pub fn with<T>(&self, f: impl FnOnce(&mut FakeState) -> T) -> T {
            match self.state.lock() {
                Ok(mut s) => f(&mut s),
                Err(p) => f(&mut p.into_inner()),
            }
        }

        /// Adds a thread.
        pub fn spawn(&self, tid: u64, name: &str) {
            self.with(|s| {
                s.tasks.push(Task {
                    tid,
                    name: name.to_owned(),
                    policy: 0,
                })
            });
        }

        /// Ends a thread.
        pub fn end(&self, tid: u64) {
            self.with(|s| {
                s.tasks.retain(|t| t.tid != tid);
                s.sched.remove(&tid);
            });
        }

        /// Moves the manual clock on.
        pub fn advance(&self, d: Duration) {
            self.with(|s| s.now = Some(s.now.unwrap_or_default() + d));
        }

        /// The log lines so far, taken.
        pub fn take_lines(&self) -> Vec<String> {
            self.with(|s| std::mem::take(&mut s.lines))
        }
    }

    impl RtSys for FakeRt {
        fn pid(&self) -> u64 {
            self.with(|s| s.pid)
        }
        fn current_tid(&self) -> Option<u64> {
            let id = std::thread::current().id();
            let name = std::thread::current().name().unwrap_or("").to_owned();
            Some(self.with(|s| {
                if let Some((_, t)) = s.by_thread.iter().find(|(i, _)| *i == id) {
                    return *t;
                }
                let t = s.next_tid;
                s.next_tid += 1;
                s.by_thread.push((id, t));
                s.tasks.push(Task {
                    tid: t,
                    name: name.chars().take(15).collect(),
                    policy: 0,
                });
                t
            }))
        }
        fn tasks(&self) -> io::Result<Vec<Task>> {
            self.with(|s| {
                if let Some(errno) = s.tasks_error {
                    return Err(io::Error::from_raw_os_error(errno));
                }
                Ok(s.tasks
                    .iter()
                    .map(|t| Task {
                        policy: s.sched.get(&t.tid).map_or(0, |p| p.0),
                        ..t.clone()
                    })
                    .collect())
            })
        }
        fn sched_of(&self, tid: u64) -> io::Result<(u32, u32)> {
            self.with(|s| {
                if let Some(errno) = s.sched_error.get(&tid) {
                    return Err(io::Error::from_raw_os_error(*errno));
                }
                if !s.tasks.iter().any(|t| t.tid == tid) {
                    return Err(io::Error::from(io::ErrorKind::NotFound));
                }
                Ok(s.sched.get(&tid).copied().unwrap_or((0, 0)))
            })
        }
        fn tid_exists(&self, tid: u64) -> io::Result<bool> {
            self.with(|s| {
                if let Some(errno) = s.exists_error.get(&tid) {
                    return Err(io::Error::from_raw_os_error(*errno));
                }
                Ok(s.tasks.iter().any(|t| t.tid == tid))
            })
        }
        fn request(&self, tid: u64, priority: u32) -> io::Result<()> {
            self.with(|s| {
                s.ensures += 1;
                s.requests.push((tid, priority));
                if s.vanish_on_request.contains(&tid) {
                    s.tasks.retain(|t| t.tid != tid);
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "rtkit: no such thread",
                    ));
                }
                if s.refuse_all || s.refuse.contains(&tid) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "rtkit: MakeThreadRealtimeWithPID: org.freedesktop.DBus.Error.AccessDenied: refused",
                    ));
                }
                s.sched.insert(tid, (SCHED_RR, priority));
                Ok(())
            })
        }
        fn make_current_realtime(&self, priority: u32) -> io::Result<()> {
            let tid = self.current_tid().unwrap_or(0);
            self.with(|s| {
                if s.refuse_current {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "rtkit: refused",
                    ));
                }
                s.sched.insert(tid, (SCHED_RR, priority));
                Ok(())
            })
        }
        fn now(&self) -> Duration {
            self.with(|s| s.now).unwrap_or_else(|| self.born.elapsed())
        }
        fn ensure_rt_time(&self) -> io::Result<bool> {
            self.with(|s| s.ensures += 1);
            Ok(false)
        }
        fn xcpu_count(&self) -> u64 {
            self.with(|s| s.xcpu)
        }
        fn take_trigger(&self, path: &Path) -> io::Result<bool> {
            Ok(self.with(|s| s.triggers.remove(path)))
        }
        fn log(&self, line: &str) {
            let line = line.to_owned();
            self.with(|s| s.lines.push(line));
        }
    }
}

#[cfg(test)]
mod tests;
