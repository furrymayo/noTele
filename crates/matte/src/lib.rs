//! `notele-matte`: the occlusion matte stage (SPEC §10).
//!
//! INTERFACE ONLY. Card P0-D fixed the trait and the keyer's palette data;
//! no keyer or model exists yet and nothing here is a working feature. The
//! colour keyer is card M2-04; a segmentation-assisted stage is Phase 3.
//!
//! The matte answers one question per pixel: may the field-anchored graphics
//! paint here (`1.0`, turf and field paint) or is something in front of the
//! field (`0.0`, players, officials, ball)? The compositor multiplies it into
//! the graphic's alpha, pixel by pixel (SPEC §11).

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
/// Inside `inner` the entry scores 1; it falls linearly to 0 at `outer`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PaletteEntry {
    pub centre: YCbCr10,
    /// Semi-axes `(y, cb, cr)` of the full-strength ellipsoid, code values.
    pub inner: [f32; 3],
    /// Semi-axes of the taper limit; each `>=` the matching `inner`.
    pub outer: [f32; 3],
}

/// A keyer preset for one venue, camera and lighting condition
/// (SPEC §10.2). Saved per venue; tunable live through the control API.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyerPreset {
    pub name: String,
    pub revision: u64,
    /// Colours that may be painted (turf, field paint, logos).
    pub include: Vec<PaletteEntry>,
    /// Colours that must never be painted (uniforms, skin, ball). Exclude
    /// wins over include.
    pub exclude: Vec<PaletteEntry>,
}

#[cfg(test)]
mod tests {
    #[test]
    fn crate_identity() {
        assert_eq!(env!("CARGO_PKG_NAME"), "notele-matte");
    }
}
