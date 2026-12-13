//! The video core (card M4-02). Each module maps to the part of the SPEC it
//! implements:
//!
//! | module | SPEC |
//! |---|---|
//! | [`config`] | §3.5 the run configuration (TOML, parse-only) |
//! | [`avcodec`] | §6.4, §13.1 audio and ancillary bytes in a frame-ring slot |
//! | [`events`] | §3.4, §15 lock-free per-frame records and log lines off the RT threads |
//! | [`clock`] | §5.1 the host output clock and its sleeper |
//! | [`layer`] | §11.3 the layer tile encoding shared with the render |
//! | [`mix`] | §11.3, T-PASS the Planar16 and v210 mixers and the reference formula |
//! | [`testrender`] | §11.3 the built-in test render's deterministic layer |
//! | [`rt`] | §3.4 the real-time thread flag and scheduling setup (D-035) |
//! | [`sink`] | §5.1, §12.1 output sinks: null, the checker (T-PASS, T-AV), file |
//! | [`core`] | §3.2, §5, §13 the video core: rings, threads, both modes |
//! | [`control`] | §13.4 the local control socket: status, mix enable/disable |
//! | [`report`] | §15 the run summary, `summary.json` and `frames.csv` |
//!
//! Every test of this card has `video::` in its path (the Prove command is
//! `cargo test -p notele-engine video::`).

pub mod avcodec;
pub mod clock;
pub mod config;
pub mod control;
pub mod core;
pub mod encode;
pub mod events;
pub mod layer;
pub mod mix;
pub mod report;
pub mod rt;
pub mod sink;
pub mod testrender;

pub use clock::{HostClock, SPIN_NS, sleep_until};
pub use config::{Config, ConfigError, InputKind, LayerSource, Mode, OutputKind, RtPolicy};
pub use core::{CoreError, CoreHandle, CoreIo, RunInfo, VideoCore, io_from_config};
pub use events::{EventQueue, FrameRecord, MixNote, MixTable};
pub use layer::{MaskRef, TILE_BYTES, TILE_WORDS, TileMut, TileRef, TileSet};
pub use mix::{MixStats, mix_planar16, mix_reference, mix_v210};
pub use report::RunSummary;
pub use rt::{
    RtOutcome, RtSetup, apply_rt, is_rt_thread, mark_current_thread_rt, rt_threads_marked,
};
pub use sink::{CheckResults, CheckSink, CheckSpec, FrameChecker, NullSink, Sink, SinkReport};
