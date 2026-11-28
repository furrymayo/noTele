//! `notele-api`: documented HTTP and WebSocket control API.
//!
//! SKELETON ONLY. This crate has no functionality yet and nothing in it is done.
//! TODO(docs/SPEC.md): the control API surface (everything an operator can do,
//! reachable from Companion) is defined in `docs/SPEC.md` (card P0-D) before any
//! code is written here.

#[cfg(test)]
mod tests {
    #[test]
    fn crate_identity() {
        assert_eq!(env!("CARGO_PKG_NAME"), "notele-api");
    }
}
