//! Operator-captured immutable floor reference (SPEC §10.4, §18).
//!
//! Capture is explicit and consumes its accumulator. A `Plate` has no mutable
//! API. Live keying is a pure per-pixel operation followed by one median;
//! only `LightingHold` and the per-frame scalar `PlateHealth` retain history.
//! No learned per-pixel background, segmentation or pixel re-allocation.

use crate::frame::FrameView;
use crate::lut::Lut;
use crate::reference;
use notele_core::camera::{CameraModel, Projection};
use notele_core::field::{Surface, SurfaceModel};
use notele_core::geometry::{ImagePoint, SurfacePoint};
use std::collections::VecDeque;
use std::sync::Arc;

mod capture;
mod file;
mod lighting;
mod support;
pub use capture::{PlateCapture, StationReport, draw};
use capture::{choose_patches, station_report};
#[cfg(test)]
use capture::{low_pass, sample_frame};
pub use file::PlateHeaderInfo;
pub use lighting::{
    Fit, FitDiagnostics, LightingHold, LightingState, PatchFitDiagnostic, PlateRangeDiagnostic,
    SubsetDistanceDiagnostic, fit_correction, fit_correction_regions,
    fit_correction_regions_checked, fit_correction_regions_checked_diagnostic,
    fit_correction_regions_checked_subset_diagnostic, fit_correction_regions_diagnostic,
};
pub use support::{PlateSupport, SUPPORT_MARGIN_CODES};

pub const TEXEL_M: f64 = 0.005;
pub const MARGIN_M: f64 = 0.5;
pub const PATCH_M: f64 = 0.10;
pub const MAX_PATCHES: usize = 16;
pub const MIN_PATCHES: usize = 4;
/// D-060: candidate stations on each sensor-patch ring.
pub const PATCH_STATIONS: usize = 64;
/// D-063 (a): ring 1, the outermost ring whose squares lie wholly inside the
/// plate region (0.45 m outside the graphic).
pub const RING1_OFFSET_M: f64 = MARGIN_M - PATCH_M / 2.0;
/// D-063 (a): ring 2, outside the plate region; its texels are station tiles.
pub const RING2_OFFSET_M: f64 = 2.5;
/// D-063 (c): at most this many patches per ring; no slot passes between rings.
pub const PATCHES_PER_RING: usize = MAX_PATCHES / 2;
/// D-063 (d): texels per side of a ring-2 station tile (`PATCH_M / TEXEL_M`).
pub const TILE_TEXELS: usize = 20;
/// Texels in one station tile.
pub const TILE_LEN: usize = TILE_TEXELS * TILE_TEXELS;
/// D-060: a station is lighting evidence only if the plate's own texture
/// (MAD of its texels) is at most this many codes in every channel.
pub const PATCH_TEXTURE_MAD_CODES: f64 = 6.0;
/// No positive display-safe hold is established. Keep the last correction
/// diagnostically, but alarm and suppress output on the first unsupported frame.
pub const HOLD_FRAMES: u32 = 0;
/// D-055 lighting family, 10-bit codes: one gain shared by all channels...
pub const FAMILY_GAIN: [f64; 2] = [0.90, 1.10];
/// ...about black for Y and neutral for Cb/Cr...
pub const FAMILY_PIVOT: [f64; 3] = [64.0, 512.0, 512.0];
/// ...plus a bounded shift per channel (Cb/Cr: the `implausible_chroma` value).
pub const FAMILY_SHIFT: [f64; 3] = [8.0, 24.0, 24.0];
// Bound allocation and malformed headers, not a second texel convention.
const MAX_TEXELS: usize = 64 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlateError(pub String);
impl std::fmt::Display for PlateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for PlateError {}
fn error(key: &str, what: &str) -> PlateError {
    PlateError(format!("{key}: {what}"))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlateRegion {
    pub graphic_id: u32,
    pub graphic: [f64; 4],
    pub region: [f64; 4],
}
impl PlateRegion {
    pub fn around(graphic_id: u32, graphic: [f64; 4]) -> Result<Self, PlateError> {
        if !graphic.iter().all(|x| x.is_finite())
            || graphic[0] >= graphic[1]
            || graphic[2] >= graphic[3]
        {
            return Err(error("graphic", "expected finite nonempty rectangle"));
        }
        let region = [
            graphic[0] - MARGIN_M,
            graphic[1] + MARGIN_M,
            graphic[2] - MARGIN_M,
            graphic[3] + MARGIN_M,
        ];
        let out = Self {
            graphic_id,
            graphic,
            region,
        };
        out.dimensions()?;
        Ok(out)
    }
    fn dimensions(&self) -> Result<(u32, u32), PlateError> {
        let expected = [
            self.graphic[0] - MARGIN_M,
            self.graphic[1] + MARGIN_M,
            self.graphic[2] - MARGIN_M,
            self.graphic[3] + MARGIN_M,
        ];
        if self.region != expected
            || !self.region.iter().all(|v| v.is_finite())
            || self.graphic[0] >= self.graphic[1]
            || self.graphic[2] >= self.graphic[3]
        {
            return Err(error("region", "must be graphic grown by MARGIN_M"));
        }
        let w = ((self.region[1] - self.region[0]) / TEXEL_M).ceil();
        let h = ((self.region[3] - self.region[2]) / TEXEL_M).ceil();
        if w < 2.0 || h < 2.0 || !w.is_finite() || !h.is_finite() || w * h > MAX_TEXELS as f64 {
            return Err(error(
                "region",
                "texel grid exceeds allocation limit or has no area",
            ));
        }
        Ok((w as u32, h as u32))
    }
    fn centre(&self, i: u32, j: u32) -> [f64; 2] {
        [
            self.region[0] + (f64::from(i) + 0.5) * TEXEL_M,
            self.region[2] + (f64::from(j) + 0.5) * TEXEL_M,
        ]
    }
}
fn inside(r: [f64; 4], p: [f64; 2]) -> bool {
    p[0] >= r[0] && p[0] <= r[1] && p[1] >= r[2] && p[1] <= r[3]
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SensorPatch {
    pub centre: [f64; 2],
    pub size_m: f64,
    /// D-063: 1 (inside the region, drawn from its texels) or 2 (outside,
    /// drawn from the station tile `station`).
    pub ring: u8,
    /// Station index on its ring, `0..PATCH_STATIONS`.
    pub station: usize,
}
impl SensorPatch {
    fn contains(&self, p: [f64; 2]) -> bool {
        (p[0] - self.centre[0]).abs() <= self.size_m / 2.0
            && (p[1] - self.centre[1]).abs() <= self.size_m / 2.0
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlateSource {
    pub clip_sha256: String,
    pub frames: Vec<u32>,
    pub view: String,
    pub captured_by: String,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Plate {
    revision: u64,
    region: PlateRegion,
    width: u32,
    height: u32,
    y: Vec<f32>,
    cb: Vec<f32>,
    cr: Vec<f32>,
    valid: Vec<u8>,
    /// D-063 (d): ring-2 station tiles, lighting evidence only (never the
    /// key, the region or the colour support).
    tiles: StationTiles,
    patches: Vec<SensorPatch>,
    source: PlateSource,
    /// Derived from the valid texels at capture/load; `None` if the hull
    /// could not be built and verified (the checked fit then refuses).
    support: Option<Arc<PlateSupport>>,
}
impl Plate {
    pub fn revision(&self) -> u64 {
        self.revision
    }
    pub fn region(&self) -> &PlateRegion {
        &self.region
    }
    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn y(&self) -> &[f32] {
        &self.y
    }
    pub fn cb(&self) -> &[f32] {
        &self.cb
    }
    pub fn cr(&self) -> &[f32] {
        &self.cr
    }
    pub fn valid(&self) -> &[u8] {
        &self.valid
    }
    pub fn patches(&self) -> &[SensorPatch] {
        &self.patches
    }
    pub fn source(&self) -> &PlateSource {
        &self.source
    }
    pub fn support(&self) -> Option<&Arc<PlateSupport>> {
        self.support.as_ref()
    }
    pub fn tiles(&self) -> &StationTiles {
        &self.tiles
    }
    /// D-060/D-063 station summary per ring (admitted, textured, invalid)
    /// for the capture report; recomputed from the texels on each call.
    pub fn station_report(&self) -> [StationReport; 2] {
        station_report(self)
    }
}

/// D-063 (d): the texels of every ring-2 station square, captured from the
/// same frames with the same camera and per-texel rule as the region.
/// Tile `k` is station `k`; texel `(i, j)` of a tile has centre
/// `centre - PATCH_M / 2 + (i + 0.5, j + 0.5) * TEXEL_M`, stored row-major.
#[derive(Clone, Debug, PartialEq)]
pub struct StationTiles {
    pub y: Vec<f32>,
    pub cb: Vec<f32>,
    pub cr: Vec<f32>,
    pub valid: Vec<u8>,
}
impl StationTiles {
    /// Texels over all tiles.
    pub const LEN: usize = PATCH_STATIONS * TILE_LEN;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Combine {
    Min,
    Difference,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DifferenceParams {
    pub mode: Combine,
    pub d_lo: f32,
    pub d_hi: f32,
    pub w_c: f32,
}
impl Default for DifferenceParams {
    fn default() -> Self {
        Self {
            mode: Combine::Min,
            d_lo: 24.0,
            d_hi: 64.0,
            w_c: 2.0,
        }
    }
}
impl DifferenceParams {
    pub fn check(&self) -> Result<(), PlateError> {
        if !self.d_lo.is_finite() || self.d_lo < 0.0 {
            return Err(error("d_lo", "must be finite and >= 0"));
        }
        if !self.d_hi.is_finite() || self.d_hi <= self.d_lo || self.d_hi > 4096.0 {
            return Err(error("d_hi", "must be finite, > d_lo and <= 4096"));
        }
        if !self.w_c.is_finite() || self.w_c <= 0.0 || self.w_c > 8.0 {
            return Err(error("w_c", "must be finite in (0, 8]"));
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Correction {
    pub gain: [f32; 3],
    pub offset: [f32; 3],
}
impl Correction {
    pub const IDENTITY: Self = Self {
        gain: [1.0; 3],
        offset: [0.0; 3],
    };
    pub fn check(&self) -> Result<(), PlateError> {
        if self
            .gain
            .iter()
            .any(|g| !g.is_finite() || !(0.5..=2.0).contains(g))
            || self.offset.iter().any(|o| !o.is_finite())
        {
            return Err(error(
                "correction",
                "finite offsets and gains in [0.5, 2] required",
            ));
        }
        Ok(())
    }
    /// Per-channel shift about the D-055 pivot at this channel's own gain.
    pub fn family_shift(&self) -> [f64; 3] {
        std::array::from_fn(|ch| {
            f64::from(self.offset[ch]) - FAMILY_PIVOT[ch] * (1.0 - f64::from(self.gain[ch]))
        })
    }
    /// Why this correction is not a member of the D-055 family; empty if it
    /// is. Reported, never clamped. Integrity (`check`) is the caller's.
    pub fn family_reason(&self) -> &'static str {
        // f32 storage of an f64 boundary value: one part in 10^6 of slack.
        const GAIN_SLACK: f64 = 1e-6;
        const SHIFT_SLACK: f64 = 1e-3;
        let shift = self.family_shift();
        if shift[1..]
            .iter()
            .zip(&FAMILY_SHIFT[1..])
            .any(|(s, bound)| s.abs() > bound + SHIFT_SLACK)
        {
            return "implausible_chroma";
        }
        let g = f64::from(self.gain[0]);
        let shared = self.gain[1..].iter().all(|other| *other == self.gain[0]);
        if !shared
            || !(FAMILY_GAIN[0] - GAIN_SLACK..=FAMILY_GAIN[1] + GAIN_SLACK).contains(&g)
            || shift[0].abs() > FAMILY_SHIFT[0] + SHIFT_SLACK
        {
            return "outside_lighting_family";
        }
        ""
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct PlateView {
    pub width: u32,
    pub height: u32,
    pub y: Vec<f32>,
    pub cb: Vec<f32>,
    pub cr: Vec<f32>,
    pub valid: Vec<u8>,
    /// Sensor-patch label (index + 1) where that patch's plate colour is
    /// drawn, else 0. D-063: ring-2 pixels lie outside the region, so they
    /// carry a label and their tile colour with `valid` 0: the fit reads
    /// them, the key, the drawn colour range and the colour support do not.
    pub patch: Vec<u8>,
    /// The colour support of the plate this view was drawn from (`draw`
    /// attaches it). The checked fit refuses without one, or when the drawn
    /// colours fall outside its bounds.
    pub support: Option<Arc<PlateSupport>>,
}
impl PlateView {
    pub fn check(&self) -> Result<(), PlateError> {
        let n = u64::from(self.width) * u64::from(self.height);
        if n == 0
            || n > usize::MAX as u64
            || [
                self.y.len(),
                self.cb.len(),
                self.cr.len(),
                self.valid.len(),
                self.patch.len(),
            ]
            .iter()
            .any(|l| *l as u64 != n)
        {
            return Err(error(
                "view",
                "raster and plane lengths differ or empty raster",
            ));
        }
        if self
            .y
            .iter()
            .chain(&self.cb)
            .chain(&self.cr)
            .any(|x| !x.is_finite())
            || self.valid.iter().any(|v| *v > 1)
            || self.patch.iter().any(|p| usize::from(*p) > MAX_PATCHES)
        {
            return Err(error(
                "view",
                "non-finite colour or invalid valid/patch value",
            ));
        }
        Ok(())
    }
    fn check_frame(&self, frame: &FrameView<'_>) -> Result<(), PlateError> {
        frame.check().map_err(|e| error("frame", &e.to_string()))?;
        self.check()?;
        if self.width != frame.width() || self.height != frame.height() {
            return Err(error("view", "raster differs from frame"));
        }
        Ok(())
    }
}

/// Combined pre-median key. Invalid inputs are integrity errors; only pixels
/// outside valid plate coverage use the colour-only key.
pub fn raw_key(
    frame: &FrameView<'_>,
    lut: &Lut,
    view: &PlateView,
    correction: Correction,
    params: &DifferenceParams,
) -> Result<Vec<f32>, PlateError> {
    view.check_frame(frame)?;
    params.check()?;
    correction.check()?;
    let mut out = reference::raw_key(frame, lut);
    for (i, key) in out.iter_mut().enumerate() {
        if view.valid[i] != 1 {
            continue;
        }
        let f = frame.colour(i % frame.width() as usize, i / frame.width() as usize);
        let p = [view.y[i], view.cb[i], view.cr[i]];
        let mut d = [0.0; 3];
        for k in 0..3 {
            d[k] = f[k] - (correction.gain[k] * p[k] + correction.offset[k]);
        }
        d[1] *= params.w_c;
        d[2] *= params.w_c;
        let distance = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        let diff = if distance <= params.d_lo {
            1.0
        } else if distance >= params.d_hi {
            0.0
        } else {
            (params.d_hi - distance) / (params.d_hi - params.d_lo)
        };
        *key = match params.mode {
            Combine::Min => key.min(diff),
            Combine::Difference => diff,
        };
    }
    Ok(out)
}
/// Exactly one existing 3 x 3 median and the existing quantisation.
pub fn key_frame(
    frame: &FrameView<'_>,
    lut: &Lut,
    view: &PlateView,
    correction: Correction,
    params: &DifferenceParams,
) -> Result<Vec<u16>, PlateError> {
    Ok(reference::median3x3(
        &raw_key(frame, lut, view, correction, params)?,
        frame.width() as usize,
        frame.height() as usize,
    )
    .into_iter()
    .map(reference::quantise)
    .collect())
}

/// History is one scalar per frame, never a per-pixel background model.
pub struct PlateHealth {
    window: usize,
    threshold: f32,
    fractions: VecDeque<f32>,
}
impl Default for PlateHealth {
    fn default() -> Self {
        Self {
            window: 300,
            threshold: 0.95,
            fractions: VecDeque::new(),
        }
    }
}
impl PlateHealth {
    pub fn new(window: usize, threshold: f32) -> Result<Self, PlateError> {
        if window == 0 {
            return Err(error("window", "must be > 0"));
        }
        if !threshold.is_finite() || !(0.0..=1.0).contains(&threshold) {
            return Err(error("threshold", "must be finite in [0, 1]"));
        }
        Ok(Self {
            window,
            threshold,
            fractions: VecDeque::new(),
        })
    }
    /// Invalid fractions count as zero (unhealthy), never mask an alarm.
    pub fn update(&mut self, region_paintable: f32) -> bool {
        if self.fractions.len() == self.window {
            self.fractions.pop_front();
        }
        self.fractions.push_back(if region_paintable.is_finite() {
            region_paintable.clamp(0.0, 1.0)
        } else {
            0.0
        });
        self.fractions.len() == self.window && self.fractions.iter().all(|f| *f < self.threshold)
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PlateStats {
    pub region_paintable: f32,
    pub patches_used: u8,
    pub lighting_alarm: bool,
    pub stale_alarm: bool,
}

#[cfg(test)]
mod tests;
