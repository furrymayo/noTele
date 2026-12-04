//! `notele-engine`: the video core and, later, the supervisor (SPEC §3).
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
//! The supervisor (SPEC §3.3, §15) is card M4-05 and is not in this crate
//! yet. This crate never depends on `notele-vision`, `notele-matte` or
//! `notele-render` (SPEC §16): the `lint-crates` gate checks it.

pub mod video;

#[cfg(test)]
mod tests {
    #[test]
    fn crate_identity() {
        assert_eq!(env!("CARGO_PKG_NAME"), "notele-engine");
    }
}
