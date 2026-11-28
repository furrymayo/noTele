//! `notele-matte`: occlusion matte, deciding paintable field vs foreground per
//! pixel.
//!
//! SKELETON ONLY. This crate has no functionality yet and nothing in it is done.
//! TODO(docs/SPEC.md): the matte stage interface (colour keyer first, replaceable
//! by a segmentation model later) is defined in `docs/SPEC.md` (card P0-D) before
//! any code is written here.

#[cfg(test)]
mod tests {
    #[test]
    fn crate_identity() {
        assert_eq!(env!("CARGO_PKG_NAME"), "notele-matte");
    }
}
