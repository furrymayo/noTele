//! `notele-vision`: field-marking detection, camera solve and tracking.
//!
//! SKELETON ONLY. This crate has no functionality yet and nothing in it is done.
//! TODO(docs/SPEC.md §7, §8): detection, solve, identity and the temporal
//! filter are specified in `docs/SPEC.md` §7 (contract) and §8 (confidence);
//! cards M2-03 and M3-01 to M3-05 implement them against the shared types in
//! `notele-core`.

#[cfg(test)]
mod tests {
    #[test]
    fn crate_identity() {
        assert_eq!(env!("CARGO_PKG_NAME"), "notele-vision");
    }
}
