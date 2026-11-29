//! `notele-engine`: output clock, frame pipeline and supervision.
//!
//! SKELETON ONLY. This crate has no functionality yet and nothing in it is done.
//! TODO(docs/SPEC.md §3, §5, §15): the video core (delay line, output clock,
//! mixer, audio and ancillary passthrough) and the supervisor are specified in
//! `docs/SPEC.md` §3 (processes), §5 (clock and budget) and §15 (failures);
//! cards M4-02 and M4-05 implement them. This crate must never depend on
//! `notele-vision`, `notele-matte` or `notele-render` (SPEC §16).

#[cfg(test)]
mod tests {
    #[test]
    fn crate_identity() {
        assert_eq!(env!("CARGO_PKG_NAME"), "notele-engine");
    }
}
