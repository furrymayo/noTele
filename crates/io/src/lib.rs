//! `notele-io`: video and ancillary-data I/O. Traits first, then file, SDI, NDI.
//!
//! SKELETON ONLY. This crate has no functionality yet and nothing in it is done.
//! TODO(docs/SPEC.md): the frame, timing and I/O trait definitions are defined in
//! `docs/SPEC.md` (card P0-D) before any code is written here. Vendor SDKs are
//! never committed (AGENTS.md).

#[cfg(test)]
mod tests {
    #[test]
    fn crate_identity() {
        assert_eq!(env!("CARGO_PKG_NAME"), "notele-io");
    }
}
