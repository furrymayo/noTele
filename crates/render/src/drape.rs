//! Draping, clipping and tessellation of a field graphic, on the CPU in
//! `f64` (docs/SPEC.md §4.8, §9.1, §11.2).
//!
//! 1. The shape becomes a closed outline in field `(x, y)`: a [`Shape::Stripe`]
//!    is the rectangle of its width around `a -> b` (the edges are offset
//!    horizontally, perpendicular to `a -> b`), an [`Shape::Area`] is its
//!    polygon, a [`Shape::Arc`] is the band between its outer and inner
//!    circles (an annular sector closed by two straight end caps; a full
//!    ring is a keyhole whose two seam edges coincide, see
//!    [`shape_outline`]). Coordinates go through the anchor's origin and
//!    heading. Every edge carries its true curve ([`EdgeCurve`]): a straight
//!    line or a circular arc; arc edges are pre-subdivided in angle here so
//!    every piece spans less than π and sags under
//!    [`ARC_PRESUBDIVIDE_SAGITTA_M`].
//! 2. Straight edges are cut into pieces of at most [`PRESUBDIVIDE_M`] and
//!    the outline is lifted onto the surface, so straight chords between
//!    neighbours stay within a fraction of a millimetre of the draped curve.
//! 3. It is clipped (Sutherland-Hodgman) to the region the frame can
//!    project: in front of the camera ([`NEAR_M`]) and inside the cone
//!    through the convex hull of the undistorted raster boundary, widened
//!    by a margin ([`ViewRegion`]). Every half-space is linear in camera
//!    coordinates, so the cut points are exact. Projection beyond the lens's
//!    valid radius is never attempted: nothing outside the hull reaches the
//!    GPU. A cut vertex that ends an arc edge is put back on its circle.
//! 4. Every edge that is part of the outline (not a clip or seam edge) is
//!    subdivided until the chord between neighbouring vertices is within
//!    [`TESSELLATION_TOLERANCE_PX`] of the true distorted, draped projection
//!    of its curve at the quarter, half and three-quarter points (SPEC §4.8
//!    allows [`TESSELLATION_LIMIT_PX`]; T-CONV measures it). Arc edges are
//!    sampled and split in angle, so every new vertex lies exactly on the
//!    circle.
//!
//! Each output vertex carries its field-frame vector from the projection
//! centre in `f64` (SPEC §4.8: made camera-relative on the CPU before the
//! `f32` upload) and its `f64` reference image position.
//!
//! On a surface plane (SPEC §11.2; card MB-01) the same steps run in the
//! plane's `(u, v)` ([`Sheet::Plane`]): the outline is mapped to field
//! points exactly (a plane needs no draping), and chords are refined
//! against the projection of the plane's points. The ground entry points
//! are unchanged ([`Sheet::Ground`]).

use notele_core::camera::{CameraModel, PixelUndistortError, Projection, UndistortError};
use notele_core::conformance::ErrorStats;
use notele_core::field::{
    ArcBand, ArcError, ArcSide, OutlineBand, OutlineError, Surface, SurfacePlane,
};
use notele_core::geometry::{CameraPoint, FieldPoint, ImagePoint, Rotation, SurfacePoint};
use notele_core::scene::{Anchor, Shape};
use std::f64::consts::{PI, TAU};
use std::fmt;

/// Tessellation target, px. Half of [`TESSELLATION_LIMIT_PX`] so the bound
/// holds between the test points too.
pub const TESSELLATION_TOLERANCE_PX: f64 = 0.01;
/// SPEC §4.8: chord versus true distorted, draped projection.
pub const TESSELLATION_LIMIT_PX: f64 = 0.02;
/// Deepest halving of one outline piece (2^-24 of a metre-long piece).
pub const MAX_SUBDIVISION_DEPTH: u32 = 24;
/// Longest outline piece before clipping, metres.
pub const PRESUBDIVIDE_M: f64 = 1.0;
/// Largest sagitta of a pre-subdivided arc piece, metres: how far the
/// straight chord between two arc vertices may leave the circle before
/// clipping (step 1).
pub const ARC_PRESUBDIVIDE_SAGITTA_M: f64 = 1e-3;
/// Near clip distance in front of the projection centre, metres.
pub const NEAR_M: f64 = 1e-3;
/// Margins tried for the view region, px beyond the raster, largest first.
pub const VIEW_MARGINS_PX: [f64; 7] = [64.0, 32.0, 16.0, 8.0, 4.0, 2.0, 0.0];
/// Samples per raster side for the view region hull.
pub const VIEW_SAMPLES_PER_SIDE: u32 = 32;
/// Most pieces one outline may be cut into before clipping.
pub const MAX_OUTLINE_PIECES: usize = 1 << 20;

/// Why a graphic's shape cannot be draped.
#[derive(Clone, Debug, PartialEq)]
pub enum ShapeError {
    /// Only field-anchored graphics are drawn by this renderer (SPEC §9.1;
    /// screen and tracked anchors are later cards).
    AnchorNotDrawn,
    /// A coordinate, width, radius, angle or heading is not finite.
    NotFinite,
    /// A stripe's `a` and `b` coincide.
    ZeroLengthStripe,
    /// A stripe's or arc's width is not `> 0`.
    BadWidth,
    /// An area has fewer than three vertices.
    TooFewVertices,
    /// The outline would need more than [`MAX_OUTLINE_PIECES`] pieces.
    TooLarge,
    /// An arc's radius is not `> width / 2` (the inner edge would reach the
    /// centre).
    RadiusTooSmall,
    /// An arc's sweep is zero or larger than a full turn in magnitude.
    BadSweep,
    /// The shape has curved edges, which [`outline`] cannot describe as a
    /// polygon; use [`shape_outline`].
    Curved,
    /// An outline's polygon or width cannot make a band (SPEC §9.1).
    Outline(OutlineError),
}

impl fmt::Display for ShapeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShapeError::AnchorNotDrawn => {
                write!(f, "only field-anchored graphics are drawn (SPEC §9.1)")
            }
            ShapeError::NotFinite => write!(f, "shape or anchor value is not finite"),
            ShapeError::ZeroLengthStripe => write!(f, "stripe has zero length"),
            ShapeError::BadWidth => write!(f, "stripe or arc width must be > 0"),
            ShapeError::TooFewVertices => write!(f, "area needs at least three vertices"),
            ShapeError::TooLarge => write!(f, "outline too long to tessellate"),
            ShapeError::RadiusTooSmall => {
                write!(f, "arc radius must exceed half its width")
            }
            ShapeError::BadSweep => {
                write!(f, "arc sweep must be non-zero and at most a full turn")
            }
            ShapeError::Curved => write!(f, "shape has curved edges; use shape_outline"),
            ShapeError::Outline(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ShapeError {}

impl From<ArcError> for ShapeError {
    fn from(e: ArcError) -> Self {
        match e {
            ArcError::NotFinite => ShapeError::NotFinite,
            ArcError::BadWidth => ShapeError::BadWidth,
            ArcError::RadiusTooSmall => ShapeError::RadiusTooSmall,
            ArcError::BadSweep => ShapeError::BadSweep,
        }
    }
}

/// The true curve of an outline edge in the field frame (after anchor
/// placement). The edge's two vertices lie on it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum EdgeCurve {
    /// A straight segment between the two vertices.
    Line,
    /// A circular arc about `centre` with radius `radius_m`, from the first
    /// vertex to the second the short way round (every arc edge spans less
    /// than π).
    Arc { centre: SurfacePoint, radius_m: f64 },
}

/// What an edge of an outline is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeKind {
    /// Part of the graphic's outline: drawn with an anti-aliased edge.
    Outline,
    /// Made by the clip: lies outside the raster (by the view margin) or
    /// behind the camera; fills, never gets an edge ramp.
    Clip,
    /// Joins the outer and inner edges of a full ring (the slit of the
    /// keyhole outline). The two seam edges coincide, so they enclose no
    /// area and cancel in the even-odd fill; fills, never gets an edge ramp.
    Seam,
}

/// The closed outline of a shape in field `(x, y)`, metres (step 1), with
/// the curve and kind of every edge `i -> i + 1` (closing edge last).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ShapeOutline {
    pub xy: Vec<SurfacePoint>,
    pub curves: Vec<EdgeCurve>,
    pub kinds: Vec<EdgeKind>,
}

/// The field-frame placement of an anchor: `local -> field`.
///
/// On a surface plane the same formula places the shape in the plane's
/// `(u, v)` (SPEC §9.1: the origin is `(u, v)`, the heading turns within
/// the plane).
fn placement(anchor: &Anchor) -> Result<impl Fn(SurfacePoint) -> SurfacePoint, ShapeError> {
    let Anchor::Field {
        origin,
        heading_rad,
        ..
    } = *anchor
    else {
        return Err(ShapeError::AnchorNotDrawn);
    };
    if !(origin.x.is_finite() && origin.y.is_finite() && heading_rad.is_finite()) {
        return Err(ShapeError::NotFinite);
    }
    let (s, c) = heading_rad.sin_cos();
    Ok(move |p: SurfacePoint| {
        SurfacePoint::new(origin.x + c * p.x - s * p.y, origin.y + s * p.x + c * p.y)
    })
}

/// A [`Shape::Arc`] placed in the field frame through its anchor (the
/// centre through the origin and heading, the angles plus the heading) and
/// normalised (positive sweep). `Ok(None)` for other shapes.
pub fn placed_arc(anchor: &Anchor, shape: &Shape) -> Result<Option<ArcBand>, ShapeError> {
    let Shape::Arc {
        centre,
        radius_m,
        start_rad,
        sweep_rad,
        width_m,
    } = shape
    else {
        return Ok(None);
    };
    let Anchor::Field { heading_rad, .. } = *anchor else {
        return Err(ShapeError::AnchorNotDrawn);
    };
    let place = placement(anchor)?;
    if !(centre.x.is_finite() && centre.y.is_finite()) {
        return Err(ShapeError::NotFinite);
    }
    let band = ArcBand::new(
        place(*centre),
        *radius_m,
        start_rad + heading_rad,
        *sweep_rad,
        *width_m,
    )?;
    Ok(Some(band))
}

/// The closed outline of a shape in field `(x, y)`, metres (step 1), as a
/// polygon. For a shape with curved edges this is [`ShapeError::Curved`]:
/// use [`shape_outline`].
pub fn outline(anchor: &Anchor, shape: &Shape) -> Result<Vec<SurfacePoint>, ShapeError> {
    let o = shape_outline(anchor, shape)?;
    if o.curves.iter().any(|c| *c != EdgeCurve::Line) {
        return Err(ShapeError::Curved);
    }
    Ok(o.xy)
}

/// The closed outline of a shape in field `(x, y)`, metres (step 1), with
/// every edge's curve and kind.
///
/// An arc band runs counter-clockwise from above like the other shapes:
/// the outer edge (radius `r + w/2`) counter-clockwise from the start angle
/// to the end angle, a straight end cap in to the inner edge, the inner
/// edge (radius `r - w/2`) clockwise back to the start angle and a straight
/// end cap out again. A full ring is a keyhole: the outer circle from the
/// start angle all the way round (its first and last vertex coincide), a
/// [`EdgeKind::Seam`] edge in to the inner circle, the inner circle all the
/// way back and a second seam edge out, coincident with the first. The two
/// seams cancel in the even-odd fill, leaving the ring.
///
/// Arc edges are pre-subdivided in angle: an edge of radius `r` over a sweep
/// `s` is cut into `n = max(ceil(s r / PRESUBDIVIDE_M), ceil(s / step))`
/// pieces with `step = min(π/16, sqrt(8 ARC_PRESUBDIVIDE_SAGITTA_M / r))`,
/// every vertex exactly on the circle.
pub fn shape_outline(anchor: &Anchor, shape: &Shape) -> Result<ShapeOutline, ShapeError> {
    let place = placement(anchor)?;
    let finite = |p: &SurfacePoint| p.x.is_finite() && p.y.is_finite();
    let straight = |xy: Vec<SurfacePoint>| {
        let n = xy.len();
        ShapeOutline {
            xy,
            curves: vec![EdgeCurve::Line; n],
            kinds: vec![EdgeKind::Outline; n],
        }
    };
    match shape {
        Shape::Stripe { a, b, width_m } => {
            if !(finite(a) && finite(b) && width_m.is_finite()) {
                return Err(ShapeError::NotFinite);
            }
            if *width_m <= 0.0 {
                return Err(ShapeError::BadWidth);
            }
            let (a, b) = (place(*a), place(*b));
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let len = dx.hypot(dy);
            if len.is_nan() || len <= 0.0 {
                return Err(ShapeError::ZeroLengthStripe);
            }
            let h = 0.5 * width_m;
            let (nx, ny) = (-dy / len * h, dx / len * h);
            // Counter-clockwise from above: right edge forward, left back.
            Ok(straight(vec![
                SurfacePoint::new(a.x - nx, a.y - ny),
                SurfacePoint::new(b.x - nx, b.y - ny),
                SurfacePoint::new(b.x + nx, b.y + ny),
                SurfacePoint::new(a.x + nx, a.y + ny),
            ]))
        }
        Shape::Area { vertices, .. } => {
            if vertices.len() < 3 {
                return Err(ShapeError::TooFewVertices);
            }
            if !vertices.iter().all(finite) {
                return Err(ShapeError::NotFinite);
            }
            Ok(straight(vertices.iter().map(|p| place(*p)).collect()))
        }
        Shape::Arc { .. } => {
            let Some(band) = placed_arc(anchor, shape)? else {
                return Err(ShapeError::Curved);
            };
            arc_outline(&band)
        }
        Shape::Outline { vertices, width_m } => {
            let band = OutlineBand::new(vertices, *width_m).map_err(ShapeError::Outline)?;
            Ok(outline_band_outline(&band, &place))
        }
    }
}

/// An outline band as one closed outline (step 1), the keyhole of a full
/// ring with straight edges: the outer loop counter-clockwise from its
/// first point all the way round (its first and last vertex coincide), a
/// [`EdgeKind::Seam`] edge in to the inner loop, the inner loop clockwise
/// all the way back and a second seam out, coincident with the first. The
/// seams cancel in the even-odd fill, leaving the band; every loop edge is
/// an outline edge (anti-aliased), bevels included.
fn outline_band_outline(
    band: &OutlineBand,
    place: &impl Fn(SurfacePoint) -> SurfacePoint,
) -> ShapeOutline {
    let (o, i) = (&band.outer, &band.inner);
    let mut out = ShapeOutline::default();
    out.xy.extend(o.iter().map(|p| place(*p)));
    out.xy.push(place(o[0]));
    out.kinds
        .extend(std::iter::repeat_n(EdgeKind::Outline, o.len()));
    out.kinds.push(EdgeKind::Seam);
    out.xy.push(place(i[0]));
    out.xy.extend(i.iter().skip(1).rev().map(|p| place(*p)));
    out.xy.push(place(i[0]));
    out.kinds
        .extend(std::iter::repeat_n(EdgeKind::Outline, i.len()));
    out.kinds.push(EdgeKind::Seam);
    out.curves = vec![EdgeCurve::Line; out.xy.len()];
    debug_assert_eq!(out.xy.len(), out.kinds.len());
    out
}

/// Pieces an arc edge of radius `r` over `sweep` radians is pre-subdivided
/// into (see [`shape_outline`]).
fn arc_pieces(sweep: f64, r: f64) -> Result<usize, ShapeError> {
    let step = (PI / 16.0).min((8.0 * ARC_PRESUBDIVIDE_SAGITTA_M / r).sqrt());
    let n = (sweep * r / PRESUBDIVIDE_M)
        .ceil()
        .max((sweep / step).ceil())
        .max(1.0);
    if !n.is_finite() || n > MAX_OUTLINE_PIECES as f64 {
        return Err(ShapeError::TooLarge);
    }
    Ok(n as usize)
}

/// Vertices on the circle of `band`'s `side` from angle `from` to `to`
/// (either direction), `n` pieces, both ends included.
fn arc_vertices(band: &ArcBand, side: ArcSide, from: f64, to: f64, n: usize) -> Vec<SurfacePoint> {
    (0..=n)
        .map(|k| {
            // The last vertex is at `to` exactly, so the end caps are radial.
            let theta = if k == n {
                to
            } else {
                from + (to - from) * (k as f64 / n as f64)
            };
            band.edge_point(theta, side)
        })
        .collect()
}

fn arc_outline(band: &ArcBand) -> Result<ShapeOutline, ShapeError> {
    let sweep = band.sweep_rad;
    let (start, end) = (band.start_rad, band.end_rad());
    let (r_out, r_in) = (band.outer_radius_m(), band.inner_radius_m());
    let n_out = arc_pieces(sweep, r_out)?;
    let n_in = arc_pieces(sweep, r_in)?;
    if n_out + n_in + 2 > MAX_OUTLINE_PIECES {
        return Err(ShapeError::TooLarge);
    }
    let cap = if band.is_full() {
        EdgeKind::Seam
    } else {
        EdgeKind::Outline
    };
    let outer = EdgeCurve::Arc {
        centre: band.centre,
        radius_m: r_out,
    };
    let inner = EdgeCurve::Arc {
        centre: band.centre,
        radius_m: r_in,
    };
    let mut o = ShapeOutline::default();
    // Outer edge, counter-clockwise from start to end.
    o.xy.extend(arc_vertices(band, ArcSide::Outer, start, end, n_out));
    o.curves.extend(std::iter::repeat_n(outer, n_out));
    o.kinds
        .extend(std::iter::repeat_n(EdgeKind::Outline, n_out));
    // End cap in to the inner edge at the end angle.
    o.curves.push(EdgeCurve::Line);
    o.kinds.push(cap);
    // Inner edge, clockwise from end back to start.
    o.xy.extend(arc_vertices(band, ArcSide::Inner, end, start, n_in));
    o.curves.extend(std::iter::repeat_n(inner, n_in));
    o.kinds.extend(std::iter::repeat_n(EdgeKind::Outline, n_in));
    // Closing cap out to the outer edge at the start angle.
    o.curves.push(EdgeCurve::Line);
    o.kinds.push(cap);
    debug_assert_eq!(o.xy.len(), o.curves.len());
    debug_assert_eq!(o.xy.len(), o.kinds.len());
    Ok(o)
}

/// Why a frame has no [`ViewRegion`] (card t_6f038794, D-077).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ViewRegionError {
    /// Not even the raster's own boundary undistorts inside the frame's
    /// valid radius (or its hull is degenerate): the lens model does not
    /// cover this frame.
    OutsideValidRadius,
    /// The distortion inverse failed to converge at a boundary sample
    /// inside the valid radius (not expected: the core's inverse bisects
    /// when Newton does not converge), with the pixel.
    NotInverted(PixelUndistortError),
}

/// The part of the image plane a frame can project (step 3): the convex
/// hull, in undistorted normalised coordinates, of the raster boundary
/// widened by `margin_px`. Inside it the lens model is valid and monotonic.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewRegion {
    /// Hull vertices, counter-clockwise (positive signed area).
    pub hull: Vec<[f64; 2]>,
    /// The margin that fitted inside the valid radius, px.
    pub margin_px: f64,
}

impl ViewRegion {
    /// The widest region from [`VIEW_MARGINS_PX`] whose boundary samples all
    /// undistort inside the frame's valid radius. `None` if not even the
    /// raster itself does (the lens profile does not cover this frame), or
    /// if the inverse failed to converge at a sample
    /// ([`ViewRegion::try_for_frame`] says which).
    pub fn for_frame(cam: &CameraModel) -> Option<ViewRegion> {
        Self::try_for_frame(cam).ok()
    }

    /// [`ViewRegion::for_frame`] with the reason for a missing region (card
    /// t_6f038794, D-077): a sample beyond the valid radius narrows the
    /// margin, as before; a sample the inverse could not solve is a located
    /// failure ([`ViewRegionError::NotInverted`]), never taken for one
    /// outside the lens's domain.
    pub fn try_for_frame(cam: &CameraModel) -> Result<ViewRegion, ViewRegionError> {
        let limit = cam.valid_radius() * (1.0 - 1e-9);
        let w = f64::from(cam.raster.width);
        let h = f64::from(cam.raster.height);
        'margins: for margin in VIEW_MARGINS_PX {
            let (u0, v0, u1, v1) = (-margin, -margin, w + margin, h + margin);
            let n = VIEW_SAMPLES_PER_SIDE;
            let mut pts = Vec::with_capacity(4 * n as usize);
            for k in 0..n {
                let t = f64::from(k) / f64::from(n);
                for p in [
                    ImagePoint::new(u0 + t * (u1 - u0), v0),
                    ImagePoint::new(u1, v0 + t * (v1 - v0)),
                    ImagePoint::new(u1 - t * (u1 - u0), v1),
                    ImagePoint::new(u0, v1 - t * (v1 - v0)),
                ] {
                    match cam.try_undistort(p) {
                        Ok(q) if q.radius() <= limit => pts.push([q.x, q.y]),
                        Err(
                            e @ PixelUndistortError {
                                error: UndistortError::NotConverged { .. },
                                ..
                            },
                        ) => return Err(ViewRegionError::NotInverted(e)),
                        _ => continue 'margins,
                    }
                }
            }
            let hull = convex_hull(pts);
            if hull.len() >= 3 {
                return Ok(ViewRegion {
                    hull,
                    margin_px: margin,
                });
            }
        }
        Err(ViewRegionError::OutsideValidRadius)
    }

    /// The clip half-spaces `g(cam) >= 0` of this region, near plane first:
    /// each is linear in camera coordinates.
    fn half_spaces(&self) -> Vec<Box<dyn Fn([f64; 3]) -> f64>> {
        let mut out: Vec<Box<dyn Fn([f64; 3]) -> f64>> = Vec::with_capacity(self.hull.len() + 1);
        out.push(Box::new(|c: [f64; 3]| c[2] - NEAR_M));
        let hull = &self.hull;
        for i in 0..hull.len() {
            let p = hull[i];
            let q = hull[(i + 1) % hull.len()];
            let e = [q[0] - p[0], q[1] - p[1]];
            // cross(e, n - p) * z with n = (x/z, y/z): linear in (x, y, z).
            out.push(Box::new(move |c: [f64; 3]| {
                e[0] * (c[1] - p[1] * c[2]) - e[1] * (c[0] - p[0] * c[2])
            }));
        }
        out
    }
}

fn cross(o: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
}

/// Andrew's monotone chain; counter-clockwise, no collinear points.
fn convex_hull(mut pts: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    pts.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }
    let mut lower: Vec<[f64; 2]> = Vec::new();
    for p in &pts {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], *p) <= 0.0 {
            lower.pop();
        }
        lower.push(*p);
    }
    let mut upper: Vec<[f64; 2]> = Vec::new();
    for p in pts.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], *p) <= 0.0 {
            upper.pop();
        }
        upper.push(*p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

/// A vertex during clipping: field-frame vector from the projection centre
/// and the same point in the camera frame (one is a rotation of the other;
/// both are carried so cut points interpolate both exactly).
#[derive(Clone, Copy, Debug, PartialEq)]
struct ClipVertex {
    rel: [f64; 3],
    cam: [f64; 3],
}

fn lerp3(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

/// The kind and curve of one edge, carried through the clip.
#[derive(Clone, Copy, Debug, PartialEq)]
struct EdgeTag {
    kind: EdgeKind,
    curve: EdgeCurve,
}

const CLIP_EDGE: EdgeTag = EdgeTag {
    kind: EdgeKind::Clip,
    curve: EdgeCurve::Line,
};

/// Sutherland-Hodgman against `g(cam) >= 0`, `g` linear. `tags[i]` is the
/// kind and curve of edge `i -> i + 1`; a cut edge keeps its tag, an edge
/// made by the clip is a straight [`EdgeKind::Clip`] edge.
fn clip_half_space(
    verts: &[ClipVertex],
    tags: &[EdgeTag],
    g: &dyn Fn([f64; 3]) -> f64,
) -> (Vec<ClipVertex>, Vec<EdgeTag>) {
    let n = verts.len();
    // Each emitted vertex with the tag of the edge arriving at it.
    let mut out: Vec<(ClipVertex, EdgeTag)> = Vec::with_capacity(n + 4);
    for i in 0..n {
        let s = verts[i];
        let e = verts[(i + 1) % n];
        let k = tags[i];
        let (gs, ge) = (g(s.cam), g(e.cam));
        let (s_in, e_in) = (gs >= 0.0, ge >= 0.0);
        let cut = || {
            let t = gs / (gs - ge);
            ClipVertex {
                rel: lerp3(s.rel, e.rel, t),
                cam: lerp3(s.cam, e.cam, t),
            }
        };
        match (s_in, e_in) {
            (true, true) => out.push((e, k)),
            (true, false) => out.push((cut(), k)),
            (false, true) => {
                out.push((cut(), CLIP_EDGE));
                out.push((e, k));
            }
            (false, false) => {}
        }
    }
    let m = out.len();
    let verts: Vec<ClipVertex> = out.iter().map(|(v, _)| *v).collect();
    let tags: Vec<EdgeTag> = (0..m).map(|j| out[(j + 1) % m].1).collect();
    (verts, tags)
}

/// Counts of tessellation shortfalls (all zero in normal operation) and
/// the frame's worst accepted chord.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DrapeStats {
    /// Test points that could not be projected (left unrefined).
    pub unprojectable: u32,
    /// Pieces still above tolerance at [`MAX_SUBDIVISION_DEPTH`].
    pub depth_capped: u32,
    /// The largest test-point distance, px, of every piece kept (straight
    /// and arc): the tessellation's own worst chord error for this outline
    /// (SPEC §4.8). At most [`TESSELLATION_TOLERANCE_PX`] unless a piece was
    /// depth-capped.
    pub chord_max_px: f64,
}

/// A graphic's outline, draped, clipped and tessellated for one frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DrapedOutline {
    /// Per vertex: field-frame vector from the projection centre, metres.
    pub rel: Vec<[f64; 3]>,
    /// Per vertex: the `f64` reference image position.
    pub image: Vec<ImagePoint>,
    /// Per vertex: field `(x, y)` (for clip cut points, of the chord).
    pub xy: Vec<SurfacePoint>,
    /// Per edge `i -> i + 1` (closing edge last).
    pub kinds: Vec<EdgeKind>,
    /// Per edge `i -> i + 1`: the true curve the edge follows.
    pub curves: Vec<EdgeCurve>,
    pub stats: DrapeStats,
}

impl DrapedOutline {
    /// Nothing of the graphic is in the projectable region.
    pub fn is_empty(&self) -> bool {
        self.rel.len() < 3
    }

    /// Bounding box of the vertices' image positions: `[u0, v0, u1, v1]`.
    pub fn image_bounds(&self) -> Option<[f64; 4]> {
        let mut b = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        for p in &self.image {
            b = [b[0].min(p.u), b[1].min(p.v), b[2].max(p.u), b[3].max(p.v)];
        }
        (b[0] <= b[2] && b[1] <= b[3]).then_some(b)
    }
}

/// Steps 2 to 4 for one straight-edged outline and one frame.
pub fn drape(
    cam: &CameraModel,
    surface: &dyn Surface,
    region: &ViewRegion,
    outline_xy: &[SurfacePoint],
) -> Result<DrapedOutline, ShapeError> {
    let n = outline_xy.len();
    let o = ShapeOutline {
        xy: outline_xy.to_vec(),
        curves: vec![EdgeCurve::Line; n],
        kinds: vec![EdgeKind::Outline; n],
    };
    drape_outline(cam, surface, region, &o)
}

/// What an outline lies on: the ground, whose `(x, y)` are field `(x, y)`
/// and whose height comes from the surface (draped), or a surface plane,
/// whose `(x, y)` are the plane's `(u, v)` (flat, mapped exactly).
#[derive(Clone, Copy)]
pub enum Sheet<'a> {
    Ground(&'a dyn Surface),
    Plane(&'a SurfacePlane),
}

impl Sheet<'_> {
    /// The field point at sheet coordinates `p`.
    pub fn point(&self, p: SurfacePoint) -> FieldPoint {
        match self {
            Sheet::Ground(s) => s.point(p),
            Sheet::Plane(pl) => pl.point(p),
        }
    }
}

/// Lifts sheet points onto the surface, camera-relative.
struct Lift<'a> {
    sheet: Sheet<'a>,
    centre: FieldPoint,
    rot: Rotation,
}

impl<'a> Lift<'a> {
    fn new(cam: &CameraModel, sheet: Sheet<'a>) -> Lift<'a> {
        Lift {
            sheet,
            centre: cam.centre(),
            rot: cam.rotation(),
        }
    }

    fn on_surface(&self, p: SurfacePoint) -> ClipVertex {
        let f = self.sheet.point(p);
        let rel = [
            f.x - self.centre.x,
            f.y - self.centre.y,
            f.z - self.centre.z,
        ];
        ClipVertex {
            rel,
            cam: self.rot.apply(rel),
        }
    }

    /// The sheet coordinates of a camera-relative point (a point of the
    /// sheet, or a chord between two): field `(x, y)` on the ground, the
    /// plane's `(u, v)` on a plane.
    fn xy_of(&self, rel: [f64; 3]) -> SurfacePoint {
        match self.sheet {
            Sheet::Ground(_) => SurfacePoint::new(rel[0] + self.centre.x, rel[1] + self.centre.y),
            Sheet::Plane(pl) => pl.coords(FieldPoint::new(
                rel[0] + self.centre.x,
                rel[1] + self.centre.y,
                rel[2] + self.centre.z,
            )),
        }
    }

    fn rel_of(&self, f: FieldPoint) -> [f64; 3] {
        [
            f.x - self.centre.x,
            f.y - self.centre.y,
            f.z - self.centre.z,
        ]
    }
}

fn image_of(cam: &CameraModel, v: &ClipVertex) -> Option<ImagePoint> {
    cam.project_camera_point(CameraPoint::new(v.cam[0], v.cam[1], v.cam[2]))
}

/// `p` moved radially onto the circle of `curve` (unchanged for a line or
/// when `p` is at the centre).
fn on_curve(curve: &EdgeCurve, p: SurfacePoint) -> SurfacePoint {
    match curve {
        EdgeCurve::Line => p,
        EdgeCurve::Arc { centre, radius_m } => {
            let (dx, dy) = (p.x - centre.x, p.y - centre.y);
            let d = dx.hypot(dy);
            if !(d.is_finite() && d > 0.0) {
                return p;
            }
            SurfacePoint::new(centre.x + radius_m * dx / d, centre.y + radius_m * dy / d)
        }
    }
}

/// Steps 2 to 4 for one outline on the ground and one frame.
pub fn drape_outline(
    cam: &CameraModel,
    surface: &dyn Surface,
    region: &ViewRegion,
    outline: &ShapeOutline,
) -> Result<DrapedOutline, ShapeError> {
    drape_outline_on(cam, Sheet::Ground(surface), region, outline)
}

/// Steps 2 to 4 for one outline on `sheet` (the ground or a plane, whose
/// outline is in plane coordinates) and one frame. The result's `xy` are
/// sheet coordinates.
pub fn drape_outline_on(
    cam: &CameraModel,
    sheet: Sheet<'_>,
    region: &ViewRegion,
    outline: &ShapeOutline,
) -> Result<DrapedOutline, ShapeError> {
    let lift = Lift::new(cam, sheet);
    // Step 2: straight edges are cut into metre pieces; arc edges were
    // pre-subdivided in angle by shape_outline and stay as they are.
    let n = outline.xy.len();
    if outline.curves.len() != n || outline.kinds.len() != n {
        // Not a well-formed outline (one curve and kind per edge).
        return Err(ShapeError::TooFewVertices);
    }
    let mut verts = Vec::new();
    let mut tags = Vec::new();
    for i in 0..n {
        let (a, b) = (outline.xy[i], outline.xy[(i + 1) % n]);
        let tag = EdgeTag {
            kind: outline.kinds[i],
            curve: outline.curves[i],
        };
        let pieces = match tag.curve {
            EdgeCurve::Line => {
                let len = a.distance(b);
                let pieces_f = (len / PRESUBDIVIDE_M).ceil().max(1.0);
                if !pieces_f.is_finite() || pieces_f > MAX_OUTLINE_PIECES as f64 {
                    return Err(ShapeError::TooLarge);
                }
                pieces_f as usize
            }
            EdgeCurve::Arc { .. } => 1,
        };
        if verts.len() + pieces > MAX_OUTLINE_PIECES {
            return Err(ShapeError::TooLarge);
        }
        for k in 0..pieces {
            let t = k as f64 / pieces as f64;
            verts.push(lift.on_surface(SurfacePoint::new(
                a.x + (b.x - a.x) * t,
                a.y + (b.y - a.y) * t,
            )));
            tags.push(tag);
        }
    }
    if verts.iter().any(|v| !v.cam.iter().all(|c| c.is_finite())) {
        // A malformed surface (NaN heights): draw nothing rather than guess.
        return Ok(DrapedOutline::default());
    }

    // Step 3.
    for g in region.half_spaces() {
        if verts.len() < 3 {
            break;
        }
        (verts, tags) = clip_half_space(&verts, &tags, g.as_ref());
    }
    if verts.len() < 3 {
        return Ok(DrapedOutline::default());
    }

    // Step 4.
    let mut out = DrapedOutline::default();
    let m = verts.len();
    // Cut points lie on chords between surface points; put the ones that
    // end an outline edge back on that edge's curve and on the surface (a
    // fraction of a millimetre) so the edge's tessellation starts on the
    // draped curve. Kept on the chord if the moved point would leave the
    // projectable region.
    for i in 0..m {
        let (next, prev) = (tags[i], tags[(i + m - 1) % m]);
        let outline_curve = [next, prev]
            .into_iter()
            .filter(|t| t.kind == EdgeKind::Outline)
            .map(|t| t.curve)
            .reduce(|a, b| if a == EdgeCurve::Line { b } else { a });
        if let Some(curve) = outline_curve {
            let s = lift.on_surface(on_curve(&curve, lift.xy_of(verts[i].rel)));
            if image_of(cam, &s).is_some() {
                verts[i] = s;
            }
        }
    }
    let mut images = Vec::with_capacity(m);
    for v in &verts {
        match image_of(cam, v) {
            Some(p) => images.push(p),
            // Inside the hull every point projects; if rounding says
            // otherwise, draw nothing rather than a wrong outline.
            None => return Ok(DrapedOutline::default()),
        }
    }
    for i in 0..m {
        let v = verts[i];
        out.rel.push(v.rel);
        out.image.push(images[i]);
        out.xy.push(lift.xy_of(v.rel));
        out.kinds.push(tags[i].kind);
        out.curves.push(tags[i].curve);
        if tags[i].kind == EdgeKind::Outline {
            let j = (i + 1) % m;
            let mut extra = Vec::new();
            refine(
                cam,
                sheet,
                &tags[i].curve,
                (lift.xy_of(v.rel), images[i]),
                (lift.xy_of(verts[j].rel), images[j]),
                0,
                &mut extra,
                &mut out.stats,
            );
            for (xy, f, img) in extra {
                out.rel.push(lift.rel_of(f));
                out.image.push(img);
                out.xy.push(xy);
                out.kinds.push(EdgeKind::Outline);
                out.curves.push(tags[i].curve);
            }
        }
    }
    Ok(out)
}

/// Distance from `p` to the segment `a b`, px.
pub fn segment_distance(p: ImagePoint, a: ImagePoint, b: ImagePoint) -> f64 {
    let (ex, ey) = (b.u - a.u, b.v - a.v);
    let l2 = ex * ex + ey * ey;
    let t = if l2 > 0.0 {
        (((p.u - a.u) * ex + (p.v - a.v) * ey) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p.u - (a.u + ex * t)).hypot(p.v - (a.v + ey * t))
}

/// `phi_b - phi_a` wrapped into `(-π, π]`.
fn wrap_angle(d: f64) -> f64 {
    let w = d.rem_euclid(TAU);
    if w > PI { w - TAU } else { w }
}

/// The point of `curve` at parameter `t` of the piece `a -> b`: along the
/// chord for a line; for an arc, at angle `phi_a + t (phi_b - phi_a)`
/// (wrapped the short way) on the circle, so it lies exactly on the arc.
fn along(curve: &EdgeCurve, a: SurfacePoint, b: SurfacePoint, t: f64) -> SurfacePoint {
    match curve {
        EdgeCurve::Line => SurfacePoint::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t),
        EdgeCurve::Arc { centre, radius_m } => {
            let phi_a = (a.y - centre.y).atan2(a.x - centre.x);
            let phi_b = (b.y - centre.y).atan2(b.x - centre.x);
            let phi = phi_a + t * wrap_angle(phi_b - phi_a);
            SurfacePoint::new(
                centre.x + radius_m * phi.cos(),
                centre.y + radius_m * phi.sin(),
            )
        }
    }
}

type Refined = (SurfacePoint, FieldPoint, ImagePoint);

/// Adds the vertices strictly between `a` and `b` (in order) that bring the
/// chord within tolerance of the draped, distorted projection of `curve`.
#[allow(clippy::too_many_arguments)]
fn refine(
    cam: &CameraModel,
    surface: Sheet<'_>,
    curve: &EdgeCurve,
    a: (SurfacePoint, ImagePoint),
    b: (SurfacePoint, ImagePoint),
    depth: u32,
    out: &mut Vec<Refined>,
    stats: &mut DrapeStats,
) {
    let at = |t: f64| {
        let xy = along(curve, a.0, b.0, t);
        let f = surface.point(xy);
        cam.project(f).map(|img| (xy, f, img))
    };
    let mut worst = 0.0_f64;
    let mut mid = None;
    for t in [0.25, 0.5, 0.75] {
        let Some(s) = at(t) else {
            stats.unprojectable += 1;
            return;
        };
        worst = worst.max(segment_distance(s.2, a.1, b.1));
        if t == 0.5 {
            mid = Some(s);
        }
    }
    if worst <= TESSELLATION_TOLERANCE_PX {
        stats.chord_max_px = stats.chord_max_px.max(worst);
        return;
    }
    if depth >= MAX_SUBDIVISION_DEPTH {
        stats.depth_capped += 1;
        stats.chord_max_px = stats.chord_max_px.max(worst);
        return;
    }
    let Some(m) = mid else { return };
    refine(cam, surface, curve, a, (m.0, m.2), depth + 1, out, stats);
    out.push(m);
    refine(cam, surface, curve, (m.0, m.2), b, depth + 1, out, stats);
}

/// Chord errors of a tessellated outline against the true draped,
/// distorted projection of each edge's curve, by curve class (SPEC §4.8
/// check). An arc edge is outer when it runs counter-clockwise about its
/// centre and inner when clockwise, which is how [`shape_outline`] lays a
/// band out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ChordErrors {
    /// Straight outline edges (stripe and area edges, arc end caps).
    pub straight: ErrorStats,
    /// Arc edges run counter-clockwise about their centre.
    pub arc_outer: ErrorStats,
    /// Arc edges run clockwise about their centre.
    pub arc_inner: ErrorStats,
    /// Test points that did not project.
    pub skipped: u64,
}

impl ChordErrors {
    /// The largest chord error over every class, px.
    pub fn max_px(&self) -> f64 {
        self.straight
            .max
            .max(self.arc_outer.max)
            .max(self.arc_inner.max)
    }
}

/// Which class a piece `a -> b` of `curve` belongs to.
fn curve_class(curve: &EdgeCurve, a: SurfacePoint, b: SurfacePoint) -> usize {
    match curve {
        EdgeCurve::Line => 0,
        EdgeCurve::Arc { centre, .. } => {
            let phi_a = (a.y - centre.y).atan2(a.x - centre.x);
            let phi_b = (b.y - centre.y).atan2(b.x - centre.x);
            if wrap_angle(phi_b - phi_a) >= 0.0 {
                1
            } else {
                2
            }
        }
    }
}

/// A tessellated piece: field `(x, y)` and image position of both ends.
type Piece = ((SurfacePoint, ImagePoint), (SurfacePoint, ImagePoint));

/// Measures one piece of `curve` at `samples` interior points.
fn chord_piece(
    cam: &CameraModel,
    surface: Sheet<'_>,
    curve: &EdgeCurve,
    (a, b): Piece,
    samples: u32,
    stats: &mut ErrorStats,
    skipped: &mut u64,
) {
    for k in 1..=samples {
        let t = f64::from(k) / f64::from(samples + 1);
        let xy = along(curve, a.0, b.0, t);
        match cam.project(surface.point(xy)) {
            Some(p) => stats.add(segment_distance(p, a.1, b.1)),
            None => *skipped += 1,
        }
    }
}

/// Chord errors of every outline edge of `d`, `samples` test points inside
/// each, by curve class.
pub fn chord_error_by_curve(
    cam: &CameraModel,
    surface: &dyn Surface,
    d: &DrapedOutline,
    samples: u32,
) -> ChordErrors {
    let mut out = ChordErrors::default();
    chord_errors_into(cam, surface, d, samples, &mut out);
    out
}

/// [`chord_error_by_curve`] accumulated into `out` (for a measurement over
/// many outlines).
pub fn chord_errors_into(
    cam: &CameraModel,
    surface: &dyn Surface,
    d: &DrapedOutline,
    samples: u32,
    out: &mut ChordErrors,
) {
    chord_errors_into_on(cam, Sheet::Ground(surface), d, samples, out);
}

/// [`chord_errors_into`] for an outline draped on `sheet`.
pub fn chord_errors_into_on(
    cam: &CameraModel,
    surface: Sheet<'_>,
    d: &DrapedOutline,
    samples: u32,
    out: &mut ChordErrors,
) {
    let m = d.rel.len();
    for i in 0..m {
        if d.kinds[i] != EdgeKind::Outline {
            continue;
        }
        let j = (i + 1) % m;
        let curve = &d.curves[i];
        let class = curve_class(curve, d.xy[i], d.xy[j]);
        let stats = match class {
            0 => &mut out.straight,
            1 => &mut out.arc_outer,
            _ => &mut out.arc_inner,
        };
        chord_piece(
            cam,
            surface,
            curve,
            ((d.xy[i], d.image[i]), (d.xy[j], d.image[j])),
            samples,
            stats,
            &mut out.skipped,
        );
    }
}

/// The largest distance, px, between the tessellated outline and the true
/// draped, distorted projection, sampled `samples` times inside every
/// outline edge (SPEC §4.8 check). Test points that do not project are
/// skipped and counted in the second value.
pub fn chord_error(
    cam: &CameraModel,
    surface: &dyn Surface,
    d: &DrapedOutline,
    samples: u32,
) -> (f64, u64) {
    let e = chord_error_by_curve(cam, surface, d, samples);
    (e.max_px(), e.skipped)
}

/// One visible run of a tessellated open curve: field `(x, y)` and the
/// `f64` image position of every vertex, in order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CurveRun {
    pub xy: Vec<SurfacePoint>,
    pub image: Vec<ImagePoint>,
}

/// Tessellates the open curve `a -> b` (an arc the short way round, so it
/// must span less than π) over the part of it the frame can project, with
/// the pre-subdivision, clipping, snap-back and angle refinement of
/// [`drape_outline`]. The curve may leave and re-enter the region, so the
/// result is a list of runs. This is how the centre line of an arc band,
/// which is not a drawn edge, is measured (render-check `--arcs`).
pub fn tessellate_curve(
    cam: &CameraModel,
    surface: &dyn Surface,
    region: &ViewRegion,
    curve: &EdgeCurve,
    a: SurfacePoint,
    b: SurfacePoint,
) -> (Vec<CurveRun>, DrapeStats) {
    let surface = Sheet::Ground(surface);
    let lift = Lift::new(cam, surface);
    let mut stats = DrapeStats::default();
    // Pre-subdivision as for an outline edge.
    let pieces = match curve {
        EdgeCurve::Line => {
            let n = (a.distance(b) / PRESUBDIVIDE_M).ceil().max(1.0);
            if !n.is_finite() || n > MAX_OUTLINE_PIECES as f64 {
                return (Vec::new(), stats);
            }
            n as usize
        }
        EdgeCurve::Arc { centre, radius_m } => {
            let phi_a = (a.y - centre.y).atan2(a.x - centre.x);
            let phi_b = (b.y - centre.y).atan2(b.x - centre.x);
            let sweep = wrap_angle(phi_b - phi_a).abs();
            match arc_pieces(sweep, *radius_m) {
                Ok(n) => n,
                Err(_) => return (Vec::new(), stats),
            }
        }
    };
    let xy: Vec<SurfacePoint> = (0..=pieces)
        .map(|k| along(curve, a, b, k as f64 / pieces as f64))
        .collect();
    let verts: Vec<ClipVertex> = xy.iter().map(|p| lift.on_surface(*p)).collect();
    if verts.iter().any(|v| !v.cam.iter().all(|c| c.is_finite())) {
        return (Vec::new(), stats);
    }
    let half_spaces = region.half_spaces();
    // Each piece's visible parameter interval; consecutive whole pieces
    // join into one run.
    let mut runs: Vec<Vec<ClipVertex>> = Vec::new();
    let mut open = false;
    for k in 0..pieces {
        let (s, e) = (verts[k], verts[k + 1]);
        let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
        for g in &half_spaces {
            let (gs, ge) = (g(s.cam), g(e.cam));
            if gs < 0.0 && ge < 0.0 {
                t0 = 1.0;
                t1 = 0.0;
                break;
            }
            if gs < 0.0 {
                t0 = t0.max(gs / (gs - ge));
            } else if ge < 0.0 {
                t1 = t1.min(gs / (gs - ge));
            }
        }
        if t0 > t1 {
            open = false;
            continue;
        }
        let at = |t: f64| {
            if t == 0.0 {
                s
            } else if t == 1.0 {
                e
            } else {
                let cut = ClipVertex {
                    rel: lerp3(s.rel, e.rel, t),
                    cam: lerp3(s.cam, e.cam, t),
                };
                let snapped = lift.on_surface(on_curve(curve, lift.xy_of(cut.rel)));
                if image_of(cam, &snapped).is_some() {
                    snapped
                } else {
                    cut
                }
            }
        };
        if !(open && t0 == 0.0) {
            runs.push(vec![at(t0)]);
        }
        if let Some(run) = runs.last_mut() {
            run.push(at(t1));
        }
        open = t1 == 1.0;
    }
    let mut out = Vec::with_capacity(runs.len());
    'runs: for run in runs {
        // Inside the hull every vertex projects; a run with one that does
        // not (rounding at the boundary) is dropped and counted.
        let mut images = Vec::with_capacity(run.len());
        for v in &run {
            match image_of(cam, v) {
                Some(p) => images.push(p),
                None => {
                    stats.unprojectable += 1;
                    continue 'runs;
                }
            }
        }
        let mut cr = CurveRun::default();
        for i in 0..run.len() {
            let xy_i = lift.xy_of(run[i].rel);
            cr.xy.push(xy_i);
            cr.image.push(images[i]);
            if i + 1 == run.len() {
                break;
            }
            let mut extra = Vec::new();
            refine(
                cam,
                surface,
                curve,
                (xy_i, images[i]),
                (lift.xy_of(run[i + 1].rel), images[i + 1]),
                0,
                &mut extra,
                &mut stats,
            );
            for (xy, _, img) in extra {
                cr.xy.push(xy);
                cr.image.push(img);
            }
        }
        out.push(cr);
    }
    (out, stats)
}

/// Chord errors of tessellated runs of `curve` (from [`tessellate_curve`]),
/// `samples` test points inside each piece, accumulated into `stats`;
/// returns the number of test points that did not project.
pub fn chord_error_runs(
    cam: &CameraModel,
    surface: &dyn Surface,
    curve: &EdgeCurve,
    runs: &[CurveRun],
    samples: u32,
    stats: &mut ErrorStats,
) -> u64 {
    let mut skipped = 0;
    let surface = Sheet::Ground(surface);
    for run in runs {
        for i in 0..run.xy.len().saturating_sub(1) {
            chord_piece(
                cam,
                surface,
                curve,
                ((run.xy[i], run.image[i]), (run.xy[i + 1], run.image[i + 1])),
                samples,
                stats,
                &mut skipped,
            );
        }
    }
    skipped
}

#[cfg(test)]
pub(crate) mod tests;
