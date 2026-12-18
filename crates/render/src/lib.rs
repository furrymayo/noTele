//! `notele-render`: field graphics drawn on the GPU with the shared
//! projection (docs/SPEC.md §4.7, §4.8, §9.1, §11.2).
//!
//! Implemented (card M1-06), in an offline context (one call draws one
//! frame and reads the layer back):
//! - [`drape`]: a field-anchored [`notele_core::scene::Shape::Stripe`],
//!   [`notele_core::scene::Shape::Area`] or (card M2-08)
//!   [`notele_core::scene::Shape::Arc`] becomes a closed outline draped on
//!   the surface, clipped to the region the lens model can project, and
//!   tessellated to [`drape::TESSELLATION_TOLERANCE_PX`] (arc edges in
//!   angle), all in `f64` through `notele-core`'s one `Projection`;
//! - [`draw`]: the outline is uploaded camera-relative in `f32`, projected by
//!   the one WGSL projection (`field.wgsl`), filled through the stencil and
//!   anti-aliased analytically from the pixel distance to the outline;
//! - [`agreement`] and [`synline`]: the T-CONV GPU part and
//!   `T-SYNLINE.analytic`, supplementary to T-SYNLINE (D-024).
//!
//! Implemented (card M2-04, D-027): [`keyer`], the GPU colour keyer behind
//! [`notele_matte::MatteStage`] (SPEC §10.2): LUT bake, per-pixel lookup,
//! 3 x 3 median, packed 16-bit matte and `MatteStats`, tested against the
//! CPU reference in `notele-matte`.
//!
//! Implemented (card M2-05): [`compositor`], the offline compositor:
//! texture-through, the matte, gate and fade multiplied into the alpha, the
//! 96 x 72 tile layer built and packed on the GPU, and the integer Y'CbCr
//! mix for both memory layouts (SPEC §11.2, §11.3; D-031 b), bit-exact
//! against its CPU reference.
//!
//! Not here yet (other cards): the verifier and gate (§8.3, §8.4), the live
//! render process (M4-04), image fills (M2-12), screen- and tracked-anchored
//! graphics (drawing one is an error, not a silent skip).

pub mod agreement;
pub mod compositor;
pub mod drape;
pub mod draw;
pub mod gate;
pub mod gpu;
pub mod image;
pub mod keyer;
pub mod stillness;
pub mod synline;
pub mod testimage;
pub mod verifier;

pub use draw::{DrawError, DrawItem, FieldGraphicsRenderer, ItemStats, Layer};
pub use gpu::{GpuContext, GpuError};
pub use keyer::ColourKeyer;

#[cfg(test)]
mod tests;
