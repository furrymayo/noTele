//! Real-time thread setup and the RT flag (SPEC §3.4, D-035).
//!
//! The video core's capture, mix and output threads call [`apply_rt`] with
//! the `[rt]` configuration when they start and [`mark_current_thread_rt`]
//! right before their steady loop begins. From then on they allocate
//! nothing, take no lock and do no I/O; the allocation-counting test
//! (`tests/video_rt_alloc.rs`) reads [`is_rt_thread`] from inside the global
//! allocator to prove it, and [`rt_threads_marked`] proves the flag was set.
//!
//! The scheduling calls themselves live in `notele_ipc::sys` (the one
//! `unsafe` module, D-033 extended by D-035); this module only applies them
//! and records what happened.

use std::cell::Cell;
use std::fmt;
use std::io;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

use notele_ipc::rtmon::RtSys;

use super::config::{RtConfig, RtPolicy};

thread_local! {
    static RT: Cell<bool> = const { Cell::new(false) };
}

static MARKED: AtomicU64 = AtomicU64::new(0);
static MEMORY_LOCK: OnceLock<RtOutcome> = OnceLock::new();

/// Marks the calling thread as real-time: its steady loop begins now.
pub fn mark_current_thread_rt() {
    RT.with(|f| f.set(true));
    MARKED.fetch_add(1, Ordering::Relaxed);
}

/// Clears the flag: the steady loop has ended and the thread is about to
/// drop its buffers and return (its real-time period is over).
pub fn unmark_current_thread_rt() {
    RT.with(|f| f.set(false));
}

/// `true` on a thread that called [`mark_current_thread_rt`]. Safe to call
/// from a global allocator: a thread-local read and nothing else.
pub fn is_rt_thread() -> bool {
    RT.try_with(|f| f.get()).unwrap_or(false)
}

/// How many threads have been marked real-time in this process.
pub fn rt_threads_marked() -> u64 {
    MARKED.load(Ordering::Relaxed)
}

/// What one real-time setting came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RtOutcome {
    /// The configuration did not ask for it.
    NotRequested,
    /// Applied.
    Ok,
    /// This host cannot do it (not Linux).
    Unsupported,
    /// The host refused: the errno text.
    Denied(String),
}

impl RtOutcome {
    fn from_result(r: Result<(), io::Error>) -> RtOutcome {
        match r {
            Ok(()) => RtOutcome::Ok,
            Err(e) if e.kind() == io::ErrorKind::Unsupported => RtOutcome::Unsupported,
            Err(e) => RtOutcome::Denied(e.to_string()),
        }
    }

    /// `true` unless the setting was requested and refused or unsupported.
    pub fn is_satisfied(&self) -> bool {
        matches!(self, RtOutcome::NotRequested | RtOutcome::Ok)
    }
}

impl fmt::Display for RtOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RtOutcome::NotRequested => f.write_str("not requested"),
            RtOutcome::Ok => f.write_str("ok"),
            RtOutcome::Unsupported => f.write_str("unsupported"),
            RtOutcome::Denied(e) => write!(f, "denied: {e}"),
        }
    }
}

/// The outcome of [`apply_rt`] on one thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RtSetup {
    /// The scheduling policy: `SCHED_FIFO` directly, or `SCHED_RR` through
    /// `rtkit` (D-075); [`RtSetup::sched`] says which was asked for.
    pub fifo: RtOutcome,
    pub pin: RtOutcome,
    pub lock_memory: RtOutcome,
    /// What `fifo` was asked for with.
    pub sched: RtPolicy,
}

impl RtSetup {
    /// `true` when every requested setting was applied.
    pub fn all_satisfied(&self) -> bool {
        self.fifo.is_satisfied() && self.others_satisfied()
    }

    /// `true` when the pin and the memory lock were applied (or not asked).
    pub fn others_satisfied(&self) -> bool {
        self.pin.is_satisfied() && self.lock_memory.is_satisfied()
    }
}

impl fmt::Display for RtSetup {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sched = match self.sched {
            RtPolicy::None | RtPolicy::Fifo => "fifo",
            RtPolicy::Rtkit => "rtkit rr",
        };
        write!(
            f,
            "{sched} {}; pin {}; lock_memory {}",
            self.fifo, self.pin, self.lock_memory
        )
    }
}

/// Applies the `[rt]` settings to the calling thread: `SCHED_FIFO` at the
/// configured priority (or `SCHED_RR` through `rtkit`, D-075), CPU pinning,
/// and `mlockall` at most once per process (every later caller sees the
/// first outcome). The `rtkit` request goes through `sys` (the host, or a
/// test's fake). Nothing here panics; the caller decides what a refusal
/// does (`rt.require`, D-035 and D-075).
pub fn apply_rt(cfg: &RtConfig, sys: &dyn RtSys) -> RtSetup {
    let fifo = match cfg.policy {
        RtPolicy::None => RtOutcome::NotRequested,
        RtPolicy::Fifo => RtOutcome::from_result(notele_ipc::set_thread_fifo(cfg.priority)),
        RtPolicy::Rtkit => RtOutcome::from_result(
            u32::try_from(cfg.priority)
                .map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))
                .and_then(|p| sys.make_current_realtime(p)),
        ),
    };
    let pin = if cfg.cpus.is_empty() {
        RtOutcome::NotRequested
    } else {
        RtOutcome::from_result(notele_ipc::pin_thread(&cfg.cpus))
    };
    let lock_memory = if cfg.lock_memory {
        MEMORY_LOCK
            .get_or_init(|| RtOutcome::from_result(notele_ipc::lock_memory()))
            .clone()
    } else {
        RtOutcome::NotRequested
    };
    RtSetup {
        fifo,
        pin,
        lock_memory,
        sched: cfg.policy,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_is_per_thread_and_counted() {
        let before = rt_threads_marked();
        assert!(!is_rt_thread());
        let seen = std::thread::spawn(|| {
            let a = is_rt_thread();
            mark_current_thread_rt();
            let b = is_rt_thread();
            unmark_current_thread_rt();
            (a, b, is_rt_thread())
        })
        .join()
        .unwrap();
        assert_eq!(seen, (false, true, false));
        assert!(!is_rt_thread(), "the flag does not leak across threads");
        assert!(rt_threads_marked() > before);
    }

    #[test]
    fn nothing_requested_is_satisfied() {
        let cfg = RtConfig {
            policy: RtPolicy::None,
            priority: 70,
            cpus: Vec::new(),
            lock_memory: false,
            require: true,
            input_threads: Vec::new(),
        };
        let s = apply_rt(&cfg, &notele_ipc::rtmon::OsRt);
        assert_eq!(
            s,
            RtSetup {
                fifo: RtOutcome::NotRequested,
                pin: RtOutcome::NotRequested,
                lock_memory: RtOutcome::NotRequested,
                sched: RtPolicy::None,
            }
        );
        assert!(s.all_satisfied());
        assert_eq!(
            s.to_string(),
            "fifo not requested; pin not requested; lock_memory not requested"
        );
    }

    #[test]
    fn refusals_are_recorded_not_panicked() {
        // FIFO and pinning are refused (unsupported here, or EPERM on a
        // Linux box without the capability) or granted; either way the
        // outcome is a value. Memory locking is never requested by a test.
        let cfg = RtConfig {
            policy: RtPolicy::Fifo,
            priority: 1,
            cpus: vec![0],
            lock_memory: false,
            require: false,
            input_threads: Vec::new(),
        };
        let s = std::thread::spawn(move || apply_rt(&cfg, &notele_ipc::rtmon::OsRt))
            .join()
            .unwrap();
        for o in [&s.fifo, &s.pin] {
            assert!(
                matches!(
                    o,
                    RtOutcome::Ok | RtOutcome::Unsupported | RtOutcome::Denied(_)
                ),
                "{o}"
            );
        }
        if cfg!(not(target_os = "linux")) {
            assert_eq!(s.fifo, RtOutcome::Unsupported);
            assert_eq!(s.pin, RtOutcome::Unsupported);
            assert!(!s.all_satisfied());
        }
        assert_eq!(s.lock_memory, RtOutcome::NotRequested);
        let rr = RtSetup {
            fifo: RtOutcome::Denied("rtkit: no system bus".into()),
            pin: RtOutcome::NotRequested,
            lock_memory: RtOutcome::NotRequested,
            sched: RtPolicy::Rtkit,
        };
        assert_eq!(
            rr.to_string(),
            "rtkit rr denied: rtkit: no system bus; pin not requested; lock_memory not requested"
        );
        assert!(!rr.all_satisfied());
        assert_eq!(
            RtOutcome::from_result(Err(io::Error::from_raw_os_error(1))).to_string(),
            format!("denied: {}", io::Error::from_raw_os_error(1))
        );
    }
}
