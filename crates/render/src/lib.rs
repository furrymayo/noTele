//! `notele-render`: scene graph and GPU compositor.
//!
//! SKELETON ONLY. This crate has no functionality yet and nothing in it is done.
//! TODO(docs/SPEC.md §9, §11): the scene model is specified in `docs/SPEC.md`
//! §9 (types in `notele-core::scene`) and the layer/compositor contract in §11;
//! cards M1-06, M2-05 and M4-04 implement them.

#[cfg(test)]
mod tests {
    #[test]
    fn crate_identity() {
        assert_eq!(env!("CARGO_PKG_NAME"), "notele-render");
    }
}
