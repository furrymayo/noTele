//! The field model (SPEC §4.1, §4.2, §9.2): the playing surface as a 3D
//! surface plus its painted markings, per venue. A sport is data (brief §2.6):
//! nothing here names a sport, a marking type or a rule; the sport definition
//! file supplies labels and ordinals.

pub mod arc;
pub mod digest;
pub mod outline;
pub mod plane;

pub use arc::{ArcBand, ArcError, ArcSide};
pub use outline::{OutlineBand, OutlineError};
pub use plane::{PlaneError, PlaneId, SurfacePlane, SurfaceRef};

use crate::geometry::{FieldPoint, FieldRay, SurfacePoint};
use std::fmt;

/// Height of the playing surface above the field origin, as a function of
/// field-frame `x` and `y` (SPEC §4.2), and where a ray meets it (SPEC
/// §4.7). Implemented by [`SurfaceModel`] (the bare model) and by
/// [`FieldModel`] (the model clamped to the venue's [`FieldExtent`]), card
/// M1-02; declared here so every crate uses one definition.
pub trait Surface {
    /// Surface height `z` in metres at `(x, y)`. `NaN` if the model is
    /// malformed (see [`SurfaceModel::check`]); callers treat a non-finite
    /// height as "no surface here".
    fn height_m(&self, p: SurfacePoint) -> f64;

    /// The 3D point on the surface at `(x, y)`.
    fn point(&self, p: SurfacePoint) -> FieldPoint {
        FieldPoint::new(p.x, p.y, self.height_m(p))
    }

    /// An upper bound on the slope `|grad h|` over the whole surface
    /// (unitless, rise over run). `f64::INFINITY` when the surface is
    /// unbounded in slope; the generic [`Surface::intersect`] then gives up
    /// and the implementation must provide its own.
    fn slope_bound(&self) -> f64;

    /// The first point where `ray` meets the surface, for a ray whose
    /// origin is on or above it. `None` if the origin is below the surface,
    /// the ray never meets it within [`MAX_RAY_RANGE_M`], or the surface is
    /// malformed. The returned point is on the surface (its `z` is
    /// `height_m(x, y)`).
    ///
    /// The default is a conservative march: with vertical gap `g` between
    /// ray and surface and `K = |d_z| + slope_bound * |d_xy|`, the ray
    /// cannot reach the surface within `g / K`, so stepping by that never
    /// skips the first crossing. It stops when the gap is at most
    /// [`SURFACE_HIT_TOLERANCE_M`].
    fn intersect(&self, ray: &FieldRay) -> Option<FieldPoint> {
        march_intersect(self, ray)
    }

    /// The surface as a closed form the GPU can intersect per pixel (SPEC
    /// §11.2 image fill): `z = -k y^2` for a flat (`k = 0`) or crowned
    /// field, `None` (the default) when there is no such form (a surveyed
    /// grid). Where it is `Some`, it must equal `height_m` inside the
    /// venue's extent; the per-pixel unprojection is only used there.
    fn quadric(&self) -> Option<SurfaceQuadric> {
        None
    }

    /// The surface plane `id` this surface carries (SPEC §4.2): a
    /// [`FieldModel`] returns its planes; the bare ground models carry none
    /// (the default), so a graphic on a plane is refused on them.
    fn plane(&self, id: &PlaneId) -> Option<&SurfacePlane> {
        let _ = id;
        None
    }
}

/// `z = -k_per_m * y^2`: the closed form of a flat or crowned surface
/// (SPEC §4.2) for per-pixel unprojection on the GPU (SPEC §11.2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurfaceQuadric {
    /// `crown_height_m / half_width_m^2`; zero for a flat field.
    pub k_per_m: f64,
}

impl SurfaceQuadric {
    pub const FLAT: SurfaceQuadric = SurfaceQuadric { k_per_m: 0.0 };

    pub fn height_m(&self, y: f64) -> f64 {
        -self.k_per_m * y * y
    }
}

/// Rays are followed at most this far, metres (much larger than any venue).
pub const MAX_RAY_RANGE_M: f64 = 5_000.0;

/// The generic intersection stops when the vertical gap between the ray
/// and the surface is at most this, metres. The horizontal error of the hit
/// is about this divided by the ray's slope relative to the surface.
pub const SURFACE_HIT_TOLERANCE_M: f64 = 1e-11;

/// Step limit of the generic intersection march.
pub const MAX_MARCH_STEPS: u32 = 100_000;

fn march_intersect<S: Surface + ?Sized>(s: &S, ray: &FieldRay) -> Option<FieldPoint> {
    let d = ray.direction;
    let k = d.z.abs() + s.slope_bound() * d.x.hypot(d.y);
    if !(k.is_finite() && k > 0.0) {
        return None;
    }
    let mut t = 0.0_f64;
    for _ in 0..MAX_MARCH_STEPS {
        let p = ray.at(t);
        let h = s.height_m(p.surface_point());
        let gap = p.z - h;
        if !gap.is_finite() {
            return None;
        }
        if gap <= SURFACE_HIT_TOLERANCE_M {
            // Only reachable from above at t > 0; at t = 0 a clearly negative
            // gap means the origin is under the surface.
            if gap < -SURFACE_HIT_TOLERANCE_M {
                return None;
            }
            return Some(FieldPoint::new(p.x, p.y, h));
        }
        t += gap / k;
        if t > MAX_RAY_RANGE_M {
            return None;
        }
    }
    None
}

/// Smallest `t >= 0` with `a t^2 + b t + c = 0`, for `c >= 0` (the ray starts
/// on or above the surface).
fn first_root(a: f64, b: f64, c: f64) -> Option<f64> {
    if !(a.is_finite() && b.is_finite() && c.is_finite()) || c < 0.0 {
        return None;
    }
    if c == 0.0 {
        return Some(0.0);
    }
    if a == 0.0 {
        return (b < 0.0).then(|| -c / b);
    }
    let disc = b * b - 4.0 * a * c;
    if disc < 0.0 {
        return None;
    }
    let sq = disc.sqrt();
    let q = -0.5 * (b + if b >= 0.0 { sq } else { -sq });
    let r1 = q / a;
    let r2 = if q == 0.0 { f64::NAN } else { c / q };
    [r1, r2]
        .into_iter()
        .filter(|t| t.is_finite() && *t >= 0.0)
        .reduce(f64::min)
}

/// Why a [`SurfaceModel`] is unusable.
#[derive(Clone, Debug, PartialEq)]
pub enum SurfaceError {
    /// A crown's height is not finite and `>= 0`, or its half width is not
    /// finite and `> 0`.
    BadCrown,
    /// A grid has fewer than 2 nodes along an axis, a spacing that is not
    /// finite and `> 0`, or a non-finite origin.
    BadGridShape,
    /// A grid's height list does not have `nodes_x * nodes_y` entries.
    BadGridLength { expected: u64, found: u64 },
    /// A grid height is not finite. Index into `heights_m`.
    BadGridHeight(usize),
    /// A field extent is not finite or has `min >= max` on an axis.
    BadExtent,
}

impl fmt::Display for SurfaceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SurfaceError::BadCrown => write!(
                f,
                "crown needs a finite height >= 0 and a finite half width > 0"
            ),
            SurfaceError::BadGridShape => write!(
                f,
                "survey grid needs >= 2 nodes per axis, finite spacing > 0 and a finite origin"
            ),
            SurfaceError::BadGridLength { expected, found } => write!(
                f,
                "survey grid has {found} heights, expected nodes_x * nodes_y = {expected}"
            ),
            SurfaceError::BadGridHeight(i) => write!(f, "survey grid height {i} is not finite"),
            SurfaceError::BadExtent => write!(f, "field extent must be finite with min < max"),
        }
    }
}

impl std::error::Error for SurfaceError {}

impl CrownProfile {
    fn valid(&self) -> bool {
        self.crown_height_m.is_finite()
            && self.crown_height_m >= 0.0
            && self.half_width_m.is_finite()
            && self.half_width_m > 0.0
    }

    /// `h(y) = -c * (y / w)^2`; `NaN` for an invalid crown.
    fn height(&self, y: f64) -> f64 {
        if !self.valid() {
            return f64::NAN;
        }
        let q = y / self.half_width_m;
        -self.crown_height_m * q * q
    }
}

impl SurveyGrid {
    /// Shape checks that cost O(1): node counts, spacing, origin, length.
    fn shape_ok(&self) -> bool {
        self.nodes_x >= 2
            && self.nodes_y >= 2
            && self.spacing_x_m.is_finite()
            && self.spacing_x_m > 0.0
            && self.spacing_y_m.is_finite()
            && self.spacing_y_m > 0.0
            && self.origin.x.is_finite()
            && self.origin.y.is_finite()
            && u64::from(self.nodes_x) * u64::from(self.nodes_y) == self.heights_m.len() as u64
    }

    /// Checks the grid shape and heights (SPEC §4.2).
    pub fn check(&self) -> Result<(), SurfaceError> {
        let shape_ok = self.nodes_x >= 2
            && self.nodes_y >= 2
            && self.spacing_x_m.is_finite()
            && self.spacing_x_m > 0.0
            && self.spacing_y_m.is_finite()
            && self.spacing_y_m > 0.0
            && self.origin.x.is_finite()
            && self.origin.y.is_finite();
        if !shape_ok {
            return Err(SurfaceError::BadGridShape);
        }
        let expected = u64::from(self.nodes_x) * u64::from(self.nodes_y);
        let found = self.heights_m.len() as u64;
        if expected != found {
            return Err(SurfaceError::BadGridLength { expected, found });
        }
        if let Some(i) = self.heights_m.iter().position(|h| !h.is_finite()) {
            return Err(SurfaceError::BadGridHeight(i));
        }
        Ok(())
    }

    /// The rectangle covered by the grid nodes.
    pub fn extent(&self) -> FieldExtent {
        FieldExtent {
            x_min_m: self.origin.x,
            x_max_m: self.origin.x + self.spacing_x_m * f64::from(self.nodes_x.saturating_sub(1)),
            y_min_m: self.origin.y,
            y_max_m: self.origin.y + self.spacing_y_m * f64::from(self.nodes_y.saturating_sub(1)),
        }
    }

    fn node(&self, i: u32, j: u32) -> f64 {
        let idx = u64::from(j) * u64::from(self.nodes_x) + u64::from(i);
        usize::try_from(idx)
            .ok()
            .and_then(|k| self.heights_m.get(k))
            .copied()
            .unwrap_or(f64::NAN)
    }

    /// Bilinear height, clamped to the grid's own rectangle (SPEC §4.2).
    /// `NaN` for a malformed grid shape; a non-finite node height gives a
    /// non-finite result near that node.
    pub fn height(&self, p: SurfacePoint) -> f64 {
        if !self.shape_ok() {
            return f64::NAN;
        }
        let axis = |v: f64, o: f64, s: f64, n: u32| -> (u32, f64) {
            let last = f64::from(n - 1);
            let g = ((v - o) / s).clamp(0.0, last);
            if g.is_nan() {
                return (0, f64::NAN);
            }
            // n >= 2, so the cell index is in [0, n - 2].
            let cell = g.floor().min(last - 1.0);
            (cell as u32, g - cell)
        };
        let (i, tx) = axis(p.x, self.origin.x, self.spacing_x_m, self.nodes_x);
        let (j, ty) = axis(p.y, self.origin.y, self.spacing_y_m, self.nodes_y);
        let h00 = self.node(i, j);
        let h10 = self.node(i + 1, j);
        let h01 = self.node(i, j + 1);
        let h11 = self.node(i + 1, j + 1);
        let a = h00 + tx * (h10 - h00);
        let b = h01 + tx * (h11 - h01);
        a + ty * (b - a)
    }

    /// `hypot(max |dh/dx|, max |dh/dy|)` over all cells: a bound on the
    /// bilinear surface's slope (inside a cell `dh/dx` is a convex
    /// combination of the two edge differences along `x`, likewise `y`).
    pub fn slope_bound(&self) -> f64 {
        if self.check().is_err() {
            return f64::INFINITY;
        }
        let mut gx: f64 = 0.0;
        let mut gy: f64 = 0.0;
        for j in 0..self.nodes_y {
            for i in 0..self.nodes_x {
                let h = self.node(i, j);
                if i + 1 < self.nodes_x {
                    gx = gx.max((self.node(i + 1, j) - h).abs() / self.spacing_x_m);
                }
                if j + 1 < self.nodes_y {
                    gy = gy.max((self.node(i, j + 1) - h).abs() / self.spacing_y_m);
                }
            }
        }
        gx.hypot(gy)
    }
}

impl SurfaceModel {
    /// Checks the model's parameters (SPEC §4.2).
    pub fn check(&self) -> Result<(), SurfaceError> {
        match self {
            SurfaceModel::Flat => Ok(()),
            SurfaceModel::Crown(c) => {
                if c.valid() {
                    Ok(())
                } else {
                    Err(SurfaceError::BadCrown)
                }
            }
            SurfaceModel::Grid(g) => g.check(),
        }
    }

    /// Slope bound over a rectangle (for the clamped surface of a
    /// [`FieldModel`]).
    fn slope_bound_within(&self, e: &FieldExtent) -> f64 {
        match self {
            SurfaceModel::Flat => 0.0,
            SurfaceModel::Crown(c) => {
                if !c.valid() {
                    return f64::INFINITY;
                }
                let y = e.y_min_m.abs().max(e.y_max_m.abs());
                2.0 * c.crown_height_m * y / (c.half_width_m * c.half_width_m)
            }
            SurfaceModel::Grid(g) => g.slope_bound(),
        }
    }
}

/// The bare model, defined everywhere: `Flat` and `Crown` by their
/// formulas, `Grid` clamped to its own node rectangle. Venue code uses the
/// [`FieldModel`] implementation, which also clamps to the field extent.
impl Surface for SurfaceModel {
    fn height_m(&self, p: SurfacePoint) -> f64 {
        match self {
            SurfaceModel::Flat => 0.0,
            SurfaceModel::Crown(c) => c.height(p.y),
            SurfaceModel::Grid(g) => g.height(p),
        }
    }

    fn slope_bound(&self) -> f64 {
        match self {
            SurfaceModel::Flat => 0.0,
            // The parabola's slope grows without bound in y.
            SurfaceModel::Crown(_) => f64::INFINITY,
            SurfaceModel::Grid(g) => g.slope_bound(),
        }
    }

    /// Closed form for `Flat` and `Crown` (a quadratic in the ray
    /// parameter), the generic march for `Grid`.
    fn intersect(&self, ray: &FieldRay) -> Option<FieldPoint> {
        let o = ray.origin;
        let d = ray.direction;
        let (a, b, c) = match self {
            SurfaceModel::Flat => (0.0, d.z, o.z),
            SurfaceModel::Crown(cp) => {
                if !cp.valid() {
                    return None;
                }
                // gap(t) = o.z + t d.z + c ((o.y + t d.y) / w)^2
                let k = cp.crown_height_m / (cp.half_width_m * cp.half_width_m);
                (
                    k * d.y * d.y,
                    d.z + 2.0 * k * o.y * d.y,
                    o.z + k * o.y * o.y,
                )
            }
            SurfaceModel::Grid(_) => return march_intersect(self, ray),
        };
        let t = first_root(a, b, c)?;
        if t > MAX_RAY_RANGE_M {
            return None;
        }
        let p = ray.at(t);
        Some(self.point(p.surface_point()))
    }

    fn quadric(&self) -> Option<SurfaceQuadric> {
        match self {
            SurfaceModel::Flat => Some(SurfaceQuadric::FLAT),
            SurfaceModel::Crown(cp) => cp.valid().then(|| SurfaceQuadric {
                k_per_m: cp.crown_height_m / (cp.half_width_m * cp.half_width_m),
            }),
            SurfaceModel::Grid(_) => None,
        }
    }
}

impl FieldExtent {
    /// Checks that the rectangle is finite and non-empty.
    pub fn check(&self) -> Result<(), SurfaceError> {
        let ok = [self.x_min_m, self.x_max_m, self.y_min_m, self.y_max_m]
            .iter()
            .all(|v| v.is_finite())
            && self.x_min_m < self.x_max_m
            && self.y_min_m < self.y_max_m;
        if ok {
            Ok(())
        } else {
            Err(SurfaceError::BadExtent)
        }
    }

    /// The nearest point of the rectangle to `p` (SPEC §4.2 clamping).
    pub fn clamp(&self, p: SurfacePoint) -> SurfacePoint {
        SurfacePoint::new(
            p.x.clamp(self.x_min_m, self.x_max_m),
            p.y.clamp(self.y_min_m, self.y_max_m),
        )
    }

    pub fn contains(&self, p: SurfacePoint) -> bool {
        p.x >= self.x_min_m && p.x <= self.x_max_m && p.y >= self.y_min_m && p.y <= self.y_max_m
    }
}

/// The venue surface: the model inside [`FieldModel::extent`], clamped to
/// the nearest edge point outside it (SPEC §4.2). `NaN` heights for a
/// malformed extent or model.
impl Surface for FieldModel {
    fn height_m(&self, p: SurfacePoint) -> f64 {
        if self.extent.check().is_err() {
            return f64::NAN;
        }
        self.surface.height_m(self.extent.clamp(p))
    }

    fn slope_bound(&self) -> f64 {
        if self.extent.check().is_err() {
            return f64::INFINITY;
        }
        self.surface.slope_bound_within(&self.extent)
    }

    /// Closed form for a flat field (clamping changes nothing), the generic
    /// march otherwise (outside the extent the clamped surface differs from
    /// the bare model, so the closed-form crown would be wrong there).
    fn intersect(&self, ray: &FieldRay) -> Option<FieldPoint> {
        self.extent.check().ok()?;
        match self.surface {
            SurfaceModel::Flat => self.surface.intersect(ray),
            _ => march_intersect(self, ray),
        }
    }

    /// The model's closed form; exact inside the extent, which is where
    /// image fills are drawn. `None` for a malformed extent.
    fn quadric(&self) -> Option<SurfaceQuadric> {
        self.extent.check().ok()?;
        self.surface.quadric()
    }

    fn plane(&self, id: &PlaneId) -> Option<&SurfacePlane> {
        FieldModel::plane(self, id)
    }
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
    /// A circular band (SPEC §9.1); stored normalised (0 < sweep <= TAU).
    Arc {
        centre: SurfacePoint,
        radius_m: f64,
        start_rad: f64,
        sweep_rad: f64,
        width_m: f64,
    },
}

/// Tolerance of the inside-the-extent test of a marking footprint, metres
/// (the sport loader's).
pub const MARKING_EXTENT_TOLERANCE_M: f64 = 1e-9;

/// The four corners of a stripe's painted band (`width_m` across
/// `a -> b`); `None` when `a` and `b` coincide.
pub fn stripe_band(a: SurfacePoint, b: SurfacePoint, width_m: f64) -> Option<[SurfacePoint; 4]> {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = dx.hypot(dy);
    if len.is_nan() || len <= 0.0 {
        return None;
    }
    let (nx, ny) = (-dy / len * width_m / 2.0, dx / len * width_m / 2.0);
    Some([
        SurfacePoint::new(a.x + nx, a.y + ny),
        SurfacePoint::new(b.x + nx, b.y + ny),
        SurfacePoint::new(b.x - nx, b.y - ny),
        SurfacePoint::new(a.x - nx, a.y - ny),
    ])
}

impl MarkingGeometry {
    /// The marking lies inside `e` (within [`MARKING_EXTENT_TOLERANCE_M`]):
    /// a polygon's vertices, an arc band's bounds, and a stripe's centre-line
    /// ends on the ground (schema 1) or, with `painted`, its four
    /// width-offset corners (a marking on a plane; a zero-length stripe is
    /// never inside).
    pub fn footprint_inside(&self, e: &FieldExtent, painted: bool) -> bool {
        let t = MARKING_EXTENT_TOLERANCE_M;
        let inside = |p: &SurfacePoint| {
            p.x >= e.x_min_m - t
                && p.x <= e.x_max_m + t
                && p.y >= e.y_min_m - t
                && p.y <= e.y_max_m + t
        };
        match self {
            MarkingGeometry::Stripe { a, b, width_m } if painted => {
                stripe_band(*a, *b, *width_m).is_some_and(|c| c.iter().all(inside))
            }
            MarkingGeometry::Stripe { a, b, .. } => inside(a) && inside(b),
            MarkingGeometry::Polygon { vertices } => vertices.iter().all(inside),
            MarkingGeometry::Arc { .. } => self.arc_band().is_some_and(|b| {
                b.is_ok_and(|b| {
                    let x = b.bounds();
                    inside(&SurfacePoint::new(x.x_min_m, x.y_min_m))
                        && inside(&SurfacePoint::new(x.x_max_m, x.y_max_m))
                })
            }),
        }
    }

    /// The arc as an [`ArcBand`], `None` for other shapes.
    pub fn arc_band(&self) -> Option<Result<ArcBand, ArcError>> {
        match self {
            MarkingGeometry::Arc {
                centre,
                radius_m,
                start_rad,
                sweep_rad,
                width_m,
            } => Some(ArcBand::new(
                *centre, *radius_m, *start_rad, *sweep_rad, *width_m,
            )),
            _ => None,
        }
    }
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
    /// On the ground or on a surface plane (SPEC §4.2, §9.1). On a plane
    /// the geometry's `(x, y)` are the plane's `(u, v)`.
    pub surface: SurfaceRef,
    /// The live line verifier may sample it (SPEC §8.3). `false` for
    /// markings that wear during play: they serve calibration only.
    pub verify: bool,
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
    /// The markings on the ground (every `surface` is
    /// [`SurfaceRef::Ground`]). Every consumer that assumes the ground
    /// (synthetic rendering, the line verifier, annotation snapping, the
    /// calibration solve) reads this list and only this list.
    pub markings: Vec<Marking>,
    /// The surface planes (SPEC §4.2): the sport's, with any venue
    /// overrides applied by id.
    pub planes: Vec<SurfacePlane>,
    /// The markings on planes, in plane coordinates (every `surface` is a
    /// [`SurfaceRef::Plane`] naming one of `planes`). Kept apart from
    /// `markings` so that no ground consumer can read one as ground.
    pub plane_markings: Vec<Marking>,
}

impl FieldModel {
    /// The surface plane with this id.
    pub fn plane(&self, id: &PlaneId) -> Option<&SurfacePlane> {
        self.planes.iter().find(|p| p.id == *id)
    }
}

#[cfg(test)]
mod tests;
