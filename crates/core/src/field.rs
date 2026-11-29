//! The field model (SPEC §4.1, §4.2, §9.2): the playing surface as a 3D
//! surface plus its painted markings, per venue. A sport is data (brief §2.6):
//! nothing here names a sport, a marking type or a rule; the sport definition
//! file supplies labels and ordinals.

use crate::geometry::{FieldPoint, SurfacePoint};

/// Height of the playing surface above the field origin, as a function of
/// field-frame `x` and `y` (SPEC §4.2). Implemented by [`SurfaceModel`] in
/// card M1-02; declared here so every crate uses one definition.
pub trait Surface {
    /// Surface height `z` in metres at `(x, y)`. Defined over the model's
    /// [`FieldExtent`]; outside it the value is clamped to the nearest edge
    /// point (SPEC §4.2).
    fn height_m(&self, p: SurfacePoint) -> f64;

    /// The 3D point on the surface at `(x, y)`.
    fn point(&self, p: SurfacePoint) -> FieldPoint;
}

/// The surface shape of one venue (SPEC §4.2). A flat field is
/// `SurfaceModel::Flat`, which is the same surface as a crown of height zero.
#[derive(Clone, Debug, PartialEq)]
pub enum SurfaceModel {
    /// `z = 0` everywhere.
    Flat,
    /// A crown that is constant along `x` (SPEC §4.2):
    /// `z = -crown_height_m * (y / half_width_m)^2`. The field centre line is
    /// the high point (`z = 0` at the origin) and each sideline is
    /// `crown_height_m` lower.
    Crown(CrownProfile),
    /// Heights surveyed on a regular grid, interpolated bilinearly
    /// (SPEC §4.2). Use when the field is not a clean parabola.
    Grid(SurveyGrid),
}

/// Parameters of a parabolic crown (SPEC §4.2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrownProfile {
    /// Height of the centre line above the sidelines, metres. `>= 0`.
    pub crown_height_m: f64,
    /// Distance from the centre line to each sideline, metres.
    pub half_width_m: f64,
}

/// Surveyed surface heights on a regular grid (SPEC §4.2).
#[derive(Clone, Debug, PartialEq)]
pub struct SurveyGrid {
    /// Field-frame position of grid node `(0, 0)`.
    pub origin: SurfacePoint,
    /// Grid spacing along `x`, metres. `> 0`.
    pub spacing_x_m: f64,
    /// Grid spacing along `y`, metres. `> 0`.
    pub spacing_y_m: f64,
    /// Number of nodes along `x`. `>= 2`.
    pub nodes_x: u32,
    /// Number of nodes along `y`. `>= 2`.
    pub nodes_y: u32,
    /// Heights in metres, row-major with `x` fastest: node `(i, j)` is
    /// `heights_m[j * nodes_x + i]`. Length `nodes_x * nodes_y`.
    pub heights_m: Vec<f64>,
}

/// The rectangle of the field frame that the surface model and the marking
/// list cover, metres. Includes end zones and the painted border.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FieldExtent {
    pub x_min_m: f64,
    pub x_max_m: f64,
    pub y_min_m: f64,
    pub y_max_m: f64,
}

/// Generic class of a painted marking, used by the detector and the solver
/// (SPEC §7.2). Sport-specific meaning lives in [`Marking::label`] and
/// [`Marking::ordinal`], which come from the sport definition.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MarkingClass {
    /// A long painted line used for registration (field lines, boundaries).
    Line,
    /// A short painted mark (ticks, hash-style marks).
    ShortMark,
    /// A painted glyph whose shape identifies it (numerals, arrows).
    Glyph,
    /// A painted area (logos, coloured zones). Used for identity and for the
    /// keyer's include palette, not for line registration.
    Region,
}

/// Shape of a marking on the surface. All coordinates are [`SurfacePoint`]s,
/// so the marking follows the crown.
#[derive(Clone, Debug, PartialEq)]
pub enum MarkingGeometry {
    /// A straight painted stripe from `a` to `b` (centre line of the stripe)
    /// with the given full width.
    Stripe {
        a: SurfacePoint,
        b: SurfacePoint,
        width_m: f64,
    },
    /// A closed polygon, vertices counter-clockwise seen from above (`+z`).
    Polygon { vertices: Vec<SurfacePoint> },
}

/// One painted marking of a venue's field model (SPEC §9.2).
#[derive(Clone, Debug, PartialEq)]
pub struct Marking {
    /// Unique within the field model, stable across revisions of the venue
    /// file (used by annotations and operator seeds).
    pub id: String,
    pub class: MarkingClass,
    /// Sport-defined label, for example the name of a repeated family of
    /// lines. Opaque to the engine.
    pub label: String,
    /// Position within a repeated family (SPEC §7.4): markings that look
    /// identical share a `label` and differ only in `ordinal`. `None` for
    /// unique markings.
    pub ordinal: Option<i32>,
    pub geometry: MarkingGeometry,
}

/// The complete field model of one venue (SPEC §4.2, §9.2): the sport's
/// nominal layout, corrected by the venue survey.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldModel {
    /// Identifier of the sport definition the layout came from.
    pub sport: String,
    /// Revision of the venue file this model was built from (SPEC §9.2).
    pub venue_revision: u64,
    pub extent: FieldExtent,
    pub surface: SurfaceModel,
    pub markings: Vec<Marking>,
}
