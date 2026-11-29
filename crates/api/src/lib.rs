//! `notele-api`: documented HTTP and WebSocket control API.
//!
//! SKELETON ONLY. This crate has no functionality yet and nothing in it is done.
//! TODO(docs/SPEC.md §14): the control API surface (everything an operator can
//! do, reachable from Companion) is outlined in `docs/SPEC.md` §14; card M5-01
//! implements it.

#[cfg(test)]
mod tests {
    #[test]
    fn crate_identity() {
        assert_eq!(env!("CARGO_PKG_NAME"), "notele-api");
    }
}
