//! `notele-ipc`: shared-memory rings and message channels between the noTele
//! processes (SPEC §13).
//!
//! SKELETON ONLY. This crate has no functionality yet and nothing in it is done.
//! TODO(docs/SPEC.md §13): the frame ring, layer ring, status blocks and message
//! channels are specified in `docs/SPEC.md` §13; card M4-01 implements them.
//! This is the one engine crate that may get a scoped `unsafe` exception (for
//! `mmap`), documented in its own `Cargo.toml` when that card lands (SPEC §16).

#[cfg(test)]
mod tests {
    #[test]
    fn crate_identity() {
        assert_eq!(env!("CARGO_PKG_NAME"), "notele-ipc");
    }
}
