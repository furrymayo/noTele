//! Draping, clipping and tessellation of a field graphic, on the CPU in
//! `f64` (docs/SPEC.md §4.8, §9.1, §11.2).
//!
//! 1. The shape becomes a closed outline in field `(x, y)`: a [`Shape::Stripe`]
//!    is the rectangle of its width around `a -> b` (the edges are offset
//!    horizontally, perpendicular to `a -> b`), an [`Shape::Area`] is its
//!    polygon. Coordinates go through the anchor's origin and heading.
//! 2. The outline is cut into pieces of at most [`PRESUBDIVIDE_M`] and lifted
//!    onto the surface, so straight chords between neighbours stay within a
//!    fraction of a millimetre of the draped curve.
//! 3. It is clipped (Sutherland-Hodgman) to the region the frame can
//!    project: in front of the camera ([`NEAR_M`]) and inside the cone
//!    through the convex hull of the undistorted raster boundary, widened
//!    by a margin ([`ViewRegion`]). Every half-space is linear in camera
//!    coordinates, so the cut points are exact. Projection beyond the lens's
//!    valid radius is never attempted: nothing outside the hull reaches the
//!    GPU.
//! 4. Every edge that is part of the outline (not a clip edge) is
//!    subdivided until the chord between neighbouring vertices is within
//!    [`TESSELLATION_TOLERANCE_PX`] of the true distorted, draped projection
//!    at the quarter, half and three-quarter points (SPEC §4.8 allows
//!    [`TESSELLATION_LIMIT_PX`]; T-CONV measures it).
//!
//! Each output vertex carries its field-frame vector from the projection
//! centre in `f64` (SPEC §4.8: made camera-relative on the CPU before the
//! `f32` upload) and its `f64` reference image position.

use notele_core::camera::{CameraModel, Projection};
use notele_core::field::Surface;
use notele_core::geometry::{CameraPoint, FieldPoint, ImagePoint, SurfacePoint};
use notele_core::scene::{Anchor, Shape};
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
    /// A coordinate, width or heading is not finite.
    NotFinite,
    /// A stripe's `a` and `b` coincide.
    ZeroLengthStripe,
    /// A stripe's width is not `> 0`.
    BadWidth,
    /// An area has fewer than three vertices.
    TooFewVertices,
    /// The outline would need more than [`MAX_OUTLINE_PIECES`] pieces.
    TooLarge,
    /// Curved shapes (arcs) are not drawn yet.
    Curved,
}

impl fmt::Display for ShapeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ShapeError::AnchorNotDrawn => {
                write!(f, "only field-anchored graphics are drawn (SPEC §9.1)")
            }
            ShapeError::NotFinite => write!(f, "shape or anchor value is not finite"),
            ShapeError::ZeroLengthStripe => write!(f, "stripe has zero length"),
            ShapeError::BadWidth => write!(f, "stripe width must be > 0"),
            ShapeError::TooFewVertices => write!(f, "area needs at least three vertices"),
            ShapeError::TooLarge => write!(f, "outline too long to tessellate"),
            ShapeError::Curved => write!(f, "curved shapes are not drawn yet"),
        }
    }
}

impl std::error::Error for ShapeError {}

/// The closed outline of a shape in field `(x, y)`, metres (step 1).
pub fn outline(anchor: &Anchor, shape: &Shape) -> Result<Vec<SurfacePoint>, ShapeError> {
    let Anchor::Field {
        origin,
        heading_rad,
    } = *anchor
    else {
        return Err(ShapeError::AnchorNotDrawn);
    };
    if !(origin.x.is_finite() && origin.y.is_finite() && heading_rad.is_finite()) {
        return Err(ShapeError::NotFinite);
    }
    let (s, c) = heading_rad.sin_cos();
    let place = |p: SurfacePoint| {
        SurfacePoint::new(origin.x + c * p.x - s * p.y, origin.y + s * p.x + c * p.y)
    };
    let finite = |p: &SurfacePoint| p.x.is_finite() && p.y.is_finite();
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
            Ok(vec![
                SurfacePoint::new(a.x - nx, a.y - ny),
                SurfacePoint::new(b.x - nx, b.y - ny),
                SurfacePoint::new(b.x + nx, b.y + ny),
                SurfacePoint::new(a.x + nx, a.y + ny),
            ])
        }
        Shape::Area { vertices } => {
            if vertices.len() < 3 {
                return Err(ShapeError::TooFewVertices);
            }
            if !vertices.iter().all(finite) {
                return Err(ShapeError::NotFinite);
            }
            Ok(vertices.iter().map(|p| place(*p)).collect())
        }
        // M2-08 step B: arcs are not tessellated yet.
        Shape::Arc { .. } => Err(ShapeError::Curved),
    }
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
    /// raster itself does (the lens profile does not cover this frame).
    pub fn for_frame(cam: &CameraModel) -> Option<ViewRegion> {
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
                    match cam.undistort(p) {
                        Some(q) if q.radius() <= limit => pts.push([q.x, q.y]),
                        _ => continue 'margins,
                    }
                }
            }
            let hull = convex_hull(pts);
            if hull.len() >= 3 {
                return Some(ViewRegion {
                    hull,
                    margin_px: margin,
                });
            }
        }
        None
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

/// What an edge of the clipped outline is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeKind {
    /// Part of the graphic's outline: drawn with an anti-aliased edge.
    Outline,
    /// Made by the clip: lies outside the raster (by the view margin) or
    /// behind the camera; fills, never gets an edge ramp.
    Clip,
}

/// Sutherland-Hodgman against `g(cam) >= 0`, `g` linear. `kinds[i]` is the
/// kind of edge `i -> i + 1`.
fn clip_half_space(
    verts: &[ClipVertex],
    kinds: &[EdgeKind],
    g: &dyn Fn([f64; 3]) -> f64,
) -> (Vec<ClipVertex>, Vec<EdgeKind>) {
    let n = verts.len();
    // Each emitted vertex with the kind of the edge arriving at it.
    let mut out: Vec<(ClipVertex, EdgeKind)> = Vec::with_capacity(n + 4);
    for i in 0..n {
        let s = verts[i];
        let e = verts[(i + 1) % n];
        let k = kinds[i];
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
                out.push((cut(), EdgeKind::Clip));
                out.push((e, k));
            }
            (false, false) => {}
        }
    }
    let m = out.len();
    let verts: Vec<ClipVertex> = out.iter().map(|(v, _)| *v).collect();
    let kinds: Vec<EdgeKind> = (0..m).map(|j| out[(j + 1) % m].1).collect();
    (verts, kinds)
}

/// Counts of tessellation shortfalls; all zero in normal operation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DrapeStats {
    /// Test points that could not be projected (left unrefined).
    pub unprojectable: u32,
    /// Pieces still above tolerance at [`MAX_SUBDIVISION_DEPTH`].
    pub depth_capped: u32,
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

/// Steps 2 to 4 for one outline and one frame.
pub fn drape(
    cam: &CameraModel,
    surface: &dyn Surface,
    region: &ViewRegion,
    outline_xy: &[SurfacePoint],
) -> Result<DrapedOutline, ShapeError> {
    let centre = cam.centre();
    let rot = cam.rotation();
    let on_surface = |p: SurfacePoint| {
        let f = surface.point(p);
        let rel = [f.x - centre.x, f.y - centre.y, f.z - centre.z];
        ClipVertex {
            rel,
            cam: rot.apply(rel),
        }
    };
    // Step 2.
    let n = outline_xy.len();
    let mut verts = Vec::new();
    for i in 0..n {
        let (a, b) = (outline_xy[i], outline_xy[(i + 1) % n]);
        let len = a.distance(b);
        let pieces_f = (len / PRESUBDIVIDE_M).ceil().max(1.0);
        if !pieces_f.is_finite() || pieces_f > MAX_OUTLINE_PIECES as f64 {
            return Err(ShapeError::TooLarge);
        }
        let pieces = pieces_f as usize;
        if verts.len() + pieces > MAX_OUTLINE_PIECES {
            return Err(ShapeError::TooLarge);
        }
        for k in 0..pieces {
            let t = k as f64 / pieces as f64;
            verts.push(on_surface(SurfacePoint::new(
                a.x + (b.x - a.x) * t,
                a.y + (b.y - a.y) * t,
            )));
        }
    }
    let mut kinds = vec![EdgeKind::Outline; verts.len()];
    if verts.iter().any(|v| !v.cam.iter().all(|c| c.is_finite())) {
        // A malformed surface (NaN heights): draw nothing rather than guess.
        return Ok(DrapedOutline::default());
    }

    // Step 3.
    (verts, kinds) = clip_half_space(&verts, &kinds, &|c| c[2] - NEAR_M);
    let hull = &region.hull;
    for i in 0..hull.len() {
        if verts.len() < 3 {
            break;
        }
        let p = hull[i];
        let q = hull[(i + 1) % hull.len()];
        let e = [q[0] - p[0], q[1] - p[1]];
        // cross(e, n - p) * z with n = (x/z, y/z): linear in (x, y, z).
        let g = move |c: [f64; 3]| e[0] * (c[1] - p[1] * c[2]) - e[1] * (c[0] - p[0] * c[2]);
        (verts, kinds) = clip_half_space(&verts, &kinds, &g);
    }
    if verts.len() < 3 {
        return Ok(DrapedOutline::default());
    }

    // Step 4.
    let mut out = DrapedOutline::default();
    let image_of =
        |v: &ClipVertex| cam.project_camera_point(CameraPoint::new(v.cam[0], v.cam[1], v.cam[2]));
    let xy_of = |rel: [f64; 3]| SurfacePoint::new(rel[0] + centre.x, rel[1] + centre.y);
    let m = verts.len();
    // Cut points lie on chords between surface points; put the ones that
    // end an outline edge back on the surface (a fraction of a millimetre)
    // so the edge's tessellation starts on the draped curve. Kept on the
    // chord if the surface point would leave the projectable region.
    for i in 0..m {
        let touches_outline =
            kinds[i] == EdgeKind::Outline || kinds[(i + m - 1) % m] == EdgeKind::Outline;
        if touches_outline {
            let s = on_surface(xy_of(verts[i].rel));
            if image_of(&s).is_some() {
                verts[i] = s;
            }
        }
    }
    let mut images = Vec::with_capacity(m);
    for v in &verts {
        match image_of(v) {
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
        out.xy.push(xy_of(v.rel));
        out.kinds.push(kinds[i]);
        if kinds[i] == EdgeKind::Outline {
            let j = (i + 1) % m;
            let mut extra = Vec::new();
            refine(
                cam,
                surface,
                (xy_of(v.rel), images[i]),
                (xy_of(verts[j].rel), images[j]),
                0,
                &mut extra,
                &mut out.stats,
            );
            for (xy, f, img) in extra {
                out.rel
                    .push([f.x - centre.x, f.y - centre.y, f.z - centre.z]);
                out.image.push(img);
                out.xy.push(xy);
                out.kinds.push(EdgeKind::Outline);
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

type Refined = (SurfacePoint, FieldPoint, ImagePoint);

/// Adds the vertices strictly between `a` and `b` (in order) that bring the
/// chord within tolerance of the draped, distorted curve.
fn refine(
    cam: &CameraModel,
    surface: &dyn Surface,
    a: (SurfacePoint, ImagePoint),
    b: (SurfacePoint, ImagePoint),
    depth: u32,
    out: &mut Vec<Refined>,
    stats: &mut DrapeStats,
) {
    let at = |t: f64| {
        let xy = SurfacePoint::new(a.0.x + (b.0.x - a.0.x) * t, a.0.y + (b.0.y - a.0.y) * t);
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
        return;
    }
    if depth >= MAX_SUBDIVISION_DEPTH {
        stats.depth_capped += 1;
        return;
    }
    let Some(m) = mid else { return };
    refine(cam, surface, a, (m.0, m.2), depth + 1, out, stats);
    out.push(m);
    refine(cam, surface, (m.0, m.2), b, depth + 1, out, stats);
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
    let mut worst = 0.0_f64;
    let mut skipped = 0;
    let m = d.rel.len();
    for i in 0..m {
        if d.kinds[i] != EdgeKind::Outline {
            continue;
        }
        let j = (i + 1) % m;
        let (a, b) = (d.xy[i], d.xy[j]);
        for k in 1..=samples {
            let t = f64::from(k) / f64::from(samples + 1);
            let xy = SurfacePoint::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);
            match cam.project(surface.point(xy)) {
                Some(p) => worst = worst.max(segment_distance(p, d.image[i], d.image[j])),
                None => skipped += 1,
            }
        }
    }
    (worst, skipped)
}

#[cfg(test)]
pub(crate) mod tests;
