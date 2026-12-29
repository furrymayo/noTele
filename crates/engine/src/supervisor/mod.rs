//! The supervisor (card M4-05; SPEC §3.3, §15 rows R1, C1, S1, V1; D-068):
//! spawns control and one render per channel as its own children, restarts
//! what exits or hangs, and watches each channel's video core through its
//! status block without ever starting, stopping or signalling it (the core
//! is its own systemd unit, `notele-video@<channel>`).
//!
//! | module | holds |
//! |---|---|
//! | [`config`] | the configuration file (`format = "notele-supervisor"`, D-068 a) |
//! | [`policy`] | the rules as pure, clock-injected functions: back-off, `restart_storm`, start grace, hung detection, the core watch (D-068 b to d) |
//! | [`run`] | the 5 ms main loop over real processes, the status block `/<prefix>-st-sup` (D-068 e) |
//! | [`notify`] | `READY=1` and `WATCHDOG=1` to `$NOTIFY_SOCKET` (D-068 e) |
//! | [`events`] | one JSON line per event to stderr and the events file (D-068 e) |
//! | [`sample`] | `notele-supervisor sample`: the crash test's heartbeat recorder (D-068 j) |
//! | [`standin`] | `notele-supervisor stand-in`: a GPU-free stand-in child for tests and drills |
//!
//! Analysis joins in M4-03 (with the hot-standby decision, D-031 g); the
//! status block keeps a counter for its restarts, at 0 until then.

pub mod config;
pub mod events;
pub mod notify;
pub mod policy;
pub mod run;
pub mod sample;
pub mod standin;

pub use config::{ConfigFault, SupervisorConfig};
pub use policy::{Backoff, BeatWatch, ChildRole, CoreWatch, Liveness, StormWindow};
pub use run::{Supervisor, run};
