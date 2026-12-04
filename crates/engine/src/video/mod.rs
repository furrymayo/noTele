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
//!
//! Every test of this card has `video::` in its path (the Prove command is
//! `cargo test -p notele-engine video::`).

pub mod avcodec;
pub mod clock;
pub mod config;
pub mod events;
pub mod layer;
pub mod mix;
pub mod testrender;

pub use clock::{HostClock, SPIN_NS, sleep_until};
pub use config::{Config, ConfigError, InputKind, LayerSource, Mode, OutputKind, RtPolicy};
pub use events::{EventQueue, FrameRecord, MixNote, MixTable};
pub use layer::{MaskRef, TILE_BYTES, TILE_WORDS, TileSet};
pub use mix::{MixStats, mix_planar16, mix_reference, mix_v210};
