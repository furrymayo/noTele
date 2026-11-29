//! `notele-render`: field graphics drawn on the GPU with the shared
//! projection (docs/SPEC.md §4.7, §4.8, §9.1, §11.2).
//!
//! Implemented (card M1-06), in an offline context (one call draws one
//! frame and reads the layer back):
//! - [`drape`]: a field-anchored [`notele_core::scene::Shape::Stripe`] or
//!   [`notele_core::scene::Shape::Area`] becomes a closed outline draped on
//!   the surface, clipped to the region the lens model can project, and
//!   tessellated to [`drape::TESSELLATION_TOLERANCE_PX`], all in `f64`
//!   through `notele-core`'s one `Projection`;
//! - [`draw`]: the outline is uploaded camera-relative in `f32`, projected by
//!   the one WGSL projection (`field.wgsl`), filled through the stencil and
//!   anti-aliased analytically from the pixel distance to the outline;
//! - [`agreement`] and [`synline`]: the T-CONV GPU part and
//!   `T-SYNLINE.analytic`, supplementary to T-SYNLINE (D-024).
//!
//! Not here yet (other cards): texture-through, matte, gate and fades per
//! pixel, the 96 x 72 tile layer and the Y'CbCr mix (SPEC §11.2, §11.3;
//! M2-05), the verifier and gate (§8.3, §8.4), the live render process
//! (M4-04), screen- and tracked-anchored graphics (drawing one is an error,
//! not a silent skip). T-SYNLINE on `SYN-P1` waits for the generator (M1-04)
//! and the suite (M1-05).

pub mod agreement;
pub mod drape;
pub mod draw;
pub mod gpu;
pub mod synline;

pub use draw::{DrawError, DrawItem, FieldGraphicsRenderer, ItemStats, Layer};
pub use gpu::{GpuContext, GpuError};

#[cfg(test)]
mod tests;
