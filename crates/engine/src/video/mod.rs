//! The video core (card M4-02). Each module maps to the part of the SPEC it
//! implements:
//!
//! | module | SPEC |
//! |---|---|
//! | [`config`] | §3.5 the run configuration (TOML, parse-only) |
//! | [`avcodec`] | §6.4, §13.1 audio and ancillary bytes in a frame-ring slot |
//! | [`events`] | §3.4, §15 lock-free per-frame records and log lines off the RT threads |
//! | [`clock`] | §5.1 the host output clock and its sleeper |
//!
//! Every test of this card has `video::` in its path (the Prove command is
//! `cargo test -p notele-engine video::`).

pub mod avcodec;
pub mod clock;
pub mod config;
pub mod events;

pub use clock::{HostClock, SPIN_NS, sleep_until};
pub use config::{Config, ConfigError, InputKind, LayerSource, Mode, OutputKind, RtPolicy};
pub use events::{EventQueue, FrameRecord, MixNote, MixTable};
