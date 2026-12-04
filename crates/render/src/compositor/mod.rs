//! The offline compositor (docs/SPEC.md §11; card M2-05): from a drawn layer
//! to a mixed 10-bit Y'CbCr frame, in three stages.
//!
//! 1. **Draw** ([`crate::draw`], M1-06): the GPU rasterises the graphics into
//!    a premultiplied R'G'B'A layer plus an auxiliary target with the
//!    texture-through weight and the under-foreground share.
//! 2. **Layer build** ([`gpu::LayerBuilder`], shader `compositor.wgsl`):
//!    three compute passes apply the matte, gate and fade to the alpha,
//!    convert the fill to Y'CbCr with texture-through (§11.2), premultiply,
//!    run the `[1 2 1] / 4` chroma filter (D-031 b) and pack the active
//!    96 x 72 tiles into integers ([`layer::TileLayer`], §11.3). The CPU
//!    statement of the same arithmetic is [`reference::build_reference`].
//! 3. **Mix** ([`mix`]): the tile layer into the video frame in place, both
//!    memory layouts (§6.3), in integers, bit-exact against
//!    [`mix::mix_reference`]; [`mix::pass_check`] is T-PASS.
//!
//! What is here is the offline, file-to-file form (`notele-tools composite`);
//! the real-time stages that publish and consume the layer across processes
//! are M4's.

pub mod gpu;
pub mod layer;
pub mod mix;
pub mod reference;

pub use gpu::{BuildError, LayerBuilder, Readback};
pub use layer::{LayerError, TILE_BYTES, TILE_H, TILE_W, TileGrid, TileLayer, tile_grid};
pub use mix::{
    MixError, MixStats, PassCheck, mix_chroma_sample, mix_luma_sample, mix_planar16, mix_reference,
    mix_v210, pass_check,
};
pub use reference::{LayerInputs, build_reference};

#[cfg(test)]
mod tests;
