//! `notele-matte`: the occlusion matte stage (SPEC §10).
//!
//! Card P0-D fixed the [`MatteStage`] trait and the keyer's palette data.
//! Card M2-04 (docs/DECISIONS.md D-027) implemented the colour keyer's
//! CPU side here:
//!
//! - [`palette`]: the score of a colour against one [`PaletteEntry`], the
//!   blend score between two include entries whose groups are declared to
//!   touch, the key of a whole [`KeyerPreset`] (exclude wins over include),
//!   and the validation rules;
//! - [`lut`]: the 129 x 129 x 129 lookup table the GPU bakes from a preset,
//!   baked here too as the reference, with the trilinear lookup;
//! - [`frame`]: CPU views of a 10-bit 4:2:2 frame in either SPEC §6.3
//!   layout, with the one chroma rule;
//! - [`reference`]: the whole keyer chain on the CPU (chroma rule, LUT
//!   lookup, 3 x 3 median, 16-bit matte, [`MatteStats`] recount), which the
//!   GPU keyer in `notele-render` is tested against;
//! - [`preset`] and [`store`]: the preset file (TOML, `schema_version = 1`)
//!   and the per-venue, per-camera, per-lighting versioned store;
//! - [`sampler`]: "sample this rectangle into include or exclude".
//!
//! No GPU API is named in this crate (SPEC §16: `notele-matte` depends on
//! `notele-core` only). The GPU keyer is `notele_render::keyer`.
//!
//! The matte answers one question per pixel: may the field-anchored graphics
//! paint here (`1.0`, turf and field paint) or is something in front of the
//! field (`0.0`, players, officials, ball)? The compositor multiplies it into
//! the graphic's alpha, pixel by pixel (SPEC §11).

pub mod frame;
pub mod lut;
pub mod palette;
pub mod plate;
pub mod preset;
pub mod reference;
pub mod sampler;
pub mod store;

use std::fmt;

use notele_core::camera::CameraModel;
use notele_core::time::FrameId;

/// What every matte stage gets besides the frame itself (SPEC §10.1).
pub struct MatteContext<'a> {
    pub frame: FrameId,
    /// The camera used to draw this frame's graphics; lets a stage limit work
    /// to the field area and the tiles that graphics cover. `None` when no
    /// field-anchored graphic is visible.
    pub camera: Option<&'a CameraModel>,
    /// Revision of the keyer preset in force (SPEC §10.2).
    pub preset_revision: u64,
}

/// Health figures every stage reports per frame (SPEC §10.3, §17). They feed
/// operator alarms, not the confidence gate: a matte can be wrong in ways it
/// cannot see.
///
/// Both fractions are over the pixels of the graphics footprint the caller
/// passed with the frame (SPEC §10.2, D-027): `paintable` counts pixels
/// whose filtered key is at least 0.9, `uncertain` those strictly between
/// 0.1 and 0.9, each divided by the footprint pixel count. Without a
/// footprint the whole frame counts. An empty footprint gives zeros.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct MatteStats {
    /// Fraction of the graphics footprint keyed as paintable.
    pub paintable_in_graphics: f32,
    /// Fraction of the graphics footprint keyed as uncertain (between 0.1
    /// and 0.9).
    pub uncertain_in_graphics: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MatteError {
    /// The stage's resources (GPU, model) are not available.
    Unavailable(String),
    /// The stage missed its time budget (SPEC §5.3).
    Late,
}

impl fmt::Display for MatteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MatteError::Unavailable(s) => write!(f, "matte unavailable: {s}"),
            MatteError::Late => f.write_str("matte late"),
        }
    }
}

impl std::error::Error for MatteError {}

/// A replaceable matte stage (SPEC §10.1). `Frame` and `Matte` are the
/// render process's GPU resources; this crate does not name a GPU API.
pub trait MatteStage {
    type Frame: ?Sized;
    type Matte: ?Sized;

    /// Short stable name for logs and the control API.
    fn name(&self) -> &str;

    /// Computes the matte for `frame` into `out`.
    fn compute(
        &mut self,
        frame: &Self::Frame,
        ctx: &MatteContext<'_>,
        out: &mut Self::Matte,
    ) -> Result<MatteStats, MatteError>;
}

/// A 10-bit Y'CbCr colour (limited range, SPEC §6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct YCbCr10 {
    pub y: u16,
    pub cb: u16,
    pub cr: u16,
}

/// One palette entry (SPEC §10.2): an axis-aligned ellipsoid in Y'CbCr.
/// Inside `inner` the entry scores 1; it falls linearly (along the ray from
/// the centre) to 0 at `outer` ([`palette::entry_score`]).
#[derive(Clone, Debug, PartialEq)]
pub struct PaletteEntry {
    /// Operator's name for the entry ("turf lit", "paint"); free text.
    pub label: String,
    /// Colour group the entry belongs to (`[a-z0-9-]+`, or empty = in no
    /// group), named by [`KeyerPreset::blend`] (D-027 l).
    pub group: String,
    pub centre: YCbCr10,
    /// Semi-axes `(y, cb, cr)` of the full-strength ellipsoid, code values.
    /// Each finite and `> 0`.
    pub inner: [f32; 3],
    /// Semi-axes of the taper limit; each finite and `>=` the matching
    /// `inner`.
    pub outer: [f32; 3],
}

/// A keyer preset for one venue, camera and lighting condition
/// (SPEC §10.2). Saved per venue; tunable live through the control API.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyerPreset {
    pub name: String,
    /// Monotonic per `(camera, lighting)` in a [`store::PresetStore`].
    pub revision: u64,
    /// Camera position the preset was made for (`[a-z0-9-]+`).
    pub camera: String,
    /// Lighting condition (`[a-z0-9-]+`); conventional values `day`,
    /// `night`, `shadow`.
    pub lighting: String,
    /// Colours that may be painted (turf, field paint, logos).
    pub include: Vec<PaletteEntry>,
    /// Colours that must never be painted (uniforms, skin, ball). Exclude
    /// wins over include.
    pub exclude: Vec<PaletteEntry>,
    /// Pairs of include groups whose colours touch on the field, so their
    /// mixtures (anti-aliased edges, thin lines, 4:2:2 chroma smear) are
    /// paintable too ([`palette::blend_score`], D-027 l). A pair may name one
    /// group twice (mixtures inside the group).
    pub blend: Vec<(String, String)>,
    /// Optional floor difference key; schema 2 when present.
    pub difference: Option<plate::DifferenceParams>,
}

#[cfg(test)]
mod tests {
    #[test]
    fn crate_identity() {
        assert_eq!(env!("CARGO_PKG_NAME"), "notele-matte");
    }
}
