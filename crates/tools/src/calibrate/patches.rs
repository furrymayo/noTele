//! Stillness reference crops (SPEC §7.6). The single implementation lives
//! in the renderer, which measures live frames against these crops with the
//! same code (`notele_render::stillness`); calibration only picks them.

pub use notele_render::stillness::{choose_patches, measure_shift};
