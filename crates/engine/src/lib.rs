//! `notele-engine`: the video core and the supervisor (SPEC §3).
//!
//! The video core ([`video`], card M4-02) is the one process that touches
//! video: it captures frames, publishes them to the frame ring, holds them
//! for the fixed latency, mixes the render's layer tiles into them at the
//! layer deadline and hands them to the output on every tick of the output
//! clock (SPEC §3.2, §5, §11.3, §13). Its rules (brief §2): a frame leaves
//! on every tick; a late layer means a clean frame, never a late or frozen
//! one; its real-time threads never allocate, lock or do I/O once running
//! (SPEC §3.4).
//!
//! The supervisor ([`supervisor`], card M4-05, D-067) spawns control and
//! one render per channel, restarts them when they exit or hang (SPEC
//! §3.3), and watches each video core through its status block without
//! ever touching it: the core runs in its own systemd unit, so a supervisor
//! crash or restart leaves the output ticking (§15 row S1). It has no GPU
//! crate: it runs the render as a program, never links it.
//!
//! This crate never depends on `notele-vision`, `notele-matte` or
//! `notele-render` (SPEC §16): the `lint-crates` gate checks it.

pub mod supervisor;
pub mod video;

#[cfg(test)]
mod tests {
    #[test]
    fn crate_identity() {
        assert_eq!(env!("CARGO_PKG_NAME"), "notele-engine");
    }
}
