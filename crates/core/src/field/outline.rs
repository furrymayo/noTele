//! The outline band (docs/SPEC.md §9.1 `Shape::Outline`): a closed polygon
//! drawn as a band of constant width centred on its edges. Generic: a box,
//! a frame or any simple polygon on any surface.
//!
//! The polygon has 3 to 64 vertices, either winding (stored
//! counter-clockwise), no repeated consecutive vertex and no two edges that
//! cross or touch except neighbours at their shared vertex. Each edge is
//! offset by half the width to both sides; at a vertex the two offset lines
//! of a side meet in a **mitre**, except that on the outer side of the join
//! (the side the corner points to) a mitre longer than
//! [`MITRE_LIMIT`] times the half width is replaced by a **bevel**: the two
//! offset edge ends joined by a straight segment. The band is the region
//! between the two offset loops; it must stay a band (each offset edge
//! keeps its edge's direction and both loops are simple), else the width is
//! too large for the polygon.

use super::FieldExtent;
use crate::geometry::SurfacePoint;
use std::fmt;

/// Most vertices of an outline.
pub const MAX_OUTLINE_VERTICES: usize = 64;
/// Fewest vertices of an outline.
pub const MIN_OUTLINE_VERTICES: usize = 3;
/// A mitre longer than this many half widths (distance from the vertex to
/// the mitre point) becomes a bevel on the outer side of the join.
pub const MITRE_LIMIT: f64 = 4.0;
/// Consecutive vertices closer than this, metres, are repeated.
pub const MIN_OUTLINE_EDGE_M: f64 = 1e-9;

/// Why an outline cannot be drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutlineError {
    /// A vertex or the width is not finite.
    NotFinite,
    /// Fewer than 3 or more than 64 vertices.
    VertexCount,
    /// The width is not `> 0`.
    BadWidth,
    /// Two consecutive vertices coincide (index of the first).
    RepeatedVertex(usize),
    /// Edges `i` and `j` cross, touch or overlap: the polygon is not simple.
    SelfIntersecting(usize, usize),
    /// The polygon encloses no area.
    Degenerate,
    /// The band's offset loops fold over: the width is too large for the
    /// polygon's edges and corners.
    TooWide,
}

impl fmt::Display for OutlineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            OutlineError::NotFinite => write!(f, "outline vertices and width must be finite"),
            OutlineError::VertexCount => write!(
                f,
                "an outline needs {MIN_OUTLINE_VERTICES} to {MAX_OUTLINE_VERTICES} vertices"
            ),
            OutlineError::BadWidth => write!(f, "outline width must be > 0"),
            OutlineError::RepeatedVertex(i) => {
                write!(f, "outline vertices {i} and {} coincide", i + 1)
            }
            OutlineError::SelfIntersecting(i, j) => {
                write!(
                    f,
                    "outline edges {i} and {j} cross: the polygon must be simple"
                )
            }
            OutlineError::Degenerate => write!(f, "outline polygon encloses no area"),
            OutlineError::TooWide => write!(
                f,
                "outline width is too large for its edges: the band folds over"
            ),
        }
    }
}

impl std::error::Error for OutlineError {}

/// A validated outline band (module docs).
#[derive(Clone, Debug, PartialEq)]
pub struct OutlineBand {
    /// The polygon, counter-clockwise seen from `+z` (or from the visible
    /// side of a plane, whose `(u, v)` are its `(x, y)`).
    pub vertices: Vec<SurfacePoint>,
    pub width_m: f64,
    /// The outer boundary (offset away from the interior), counter-clockwise,
    /// one point per vertex, two at a bevel.
    pub outer: Vec<SurfacePoint>,
    /// The inner boundary (offset toward the interior), counter-clockwise,
    /// one point per vertex, two at a bevel.
    pub inner: Vec<SurfacePoint>,
}

fn sub(a: SurfacePoint, b: SurfacePoint) -> (f64, f64) {
    (a.x - b.x, a.y - b.y)
}

fn cross(a: (f64, f64), b: (f64, f64)) -> f64 {
    a.0 * b.1 - a.1 * b.0
}

/// Twice the signed area (shoelace), positive counter-clockwise.
fn area_x2(p: &[SurfacePoint]) -> f64 {
    let n = p.len();
    (0..n)
        .map(|k| {
            let (a, b) = (p[k], p[(k + 1) % n]);
            a.x * b.y - b.x * a.y
        })
        .sum()
}

/// Whether the closed segments `p1 p2` and `q1 q2` share a point.
fn segments_meet(p1: SurfacePoint, p2: SurfacePoint, q1: SurfacePoint, q2: SurfacePoint) -> bool {
    let d1 = cross(sub(p2, p1), sub(q1, p1));
    let d2 = cross(sub(p2, p1), sub(q2, p1));
    let d3 = cross(sub(q2, q1), sub(p1, q1));
    let d4 = cross(sub(q2, q1), sub(p2, q1));
    if ((d1 > 0.0 && d2 < 0.0) || (d1 < 0.0 && d2 > 0.0))
        && ((d3 > 0.0 && d4 < 0.0) || (d3 < 0.0 && d4 > 0.0))
    {
        return true;
    }
    let on = |a: SurfacePoint, b: SurfacePoint, p: SurfacePoint, d: f64| {
        d == 0.0
            && p.x >= a.x.min(b.x)
            && p.x <= a.x.max(b.x)
            && p.y >= a.y.min(b.y)
            && p.y <= a.y.max(b.y)
    };
    on(p1, p2, q1, d1) || on(p1, p2, q2, d2) || on(q1, q2, p1, d3) || on(q1, q2, p2, d4)
}

/// `Err((i, j))` for the first pair of edges of the closed polygon that
/// meet other than neighbours at their shared vertex (or that overlap as
/// neighbours: a reversal).
fn simple(p: &[SurfacePoint]) -> Result<(), (usize, usize)> {
    let n = p.len();
    for i in 0..n {
        let (a, b) = (p[i], p[(i + 1) % n]);
        for j in i + 1..n {
            let (c, d) = (p[j], p[(j + 1) % n]);
            let next = j == i + 1;
            let prev = i == 0 && j == n - 1;
            if next || prev {
                // Neighbours share one vertex; they may not fold back on
                // each other (collinear and opposite).
                let (e0, e1) = if next {
                    (sub(b, a), sub(d, c))
                } else {
                    (sub(d, c), sub(b, a))
                };
                if cross(e0, e1) == 0.0 && e0.0 * e1.0 + e0.1 * e1.1 < 0.0 {
                    return Err((i, j));
                }
                continue;
            }
            if segments_meet(a, b, c, d) {
                return Err((i, j));
            }
        }
    }
    Ok(())
}

impl OutlineBand {
    /// Validates the polygon and width and builds both offset loops
    /// (module docs). Either winding is accepted.
    pub fn new(vertices: &[SurfacePoint], width_m: f64) -> Result<OutlineBand, OutlineError> {
        let n = vertices.len();
        if !(MIN_OUTLINE_VERTICES..=MAX_OUTLINE_VERTICES).contains(&n) {
            return Err(OutlineError::VertexCount);
        }
        if !(width_m.is_finite() && vertices.iter().all(|p| p.x.is_finite() && p.y.is_finite())) {
            return Err(OutlineError::NotFinite);
        }
        if width_m <= 0.0 {
            return Err(OutlineError::BadWidth);
        }
        for i in 0..n {
            if vertices[i].distance(vertices[(i + 1) % n]) < MIN_OUTLINE_EDGE_M {
                return Err(OutlineError::RepeatedVertex(i));
            }
        }
        simple(vertices).map_err(|(i, j)| OutlineError::SelfIntersecting(i, j))?;
        let a2 = area_x2(vertices);
        if !a2.is_normal() {
            return Err(OutlineError::Degenerate);
        }
        let mut v = vertices.to_vec();
        if a2 < 0.0 {
            v.reverse();
        }
        let h = 0.5 * width_m;
        // Outward unit normal of edge k (k -> k + 1) of a counter-clockwise
        // polygon: the right-hand normal.
        let normal = |k: usize| {
            let (dx, dy) = sub(v[(k + 1) % n], v[k]);
            let len = dx.hypot(dy);
            (dy / len, -dx / len)
        };
        let mut outer = Vec::with_capacity(n + 4);
        let mut inner = Vec::with_capacity(n + 4);
        // Per vertex, the index of the first and the last loop point it
        // produced (two at a bevel), outer then inner.
        let mut spans: Vec<[(usize, usize); 2]> = Vec::with_capacity(n);
        for k in 0..n {
            let p = v[k];
            let (n0, n1) = (normal((k + n - 1) % n), normal(k));
            let m = (n0.0 + n1.0, n0.1 + n1.1);
            let ml = m.0.hypot(m.1);
            let e_in = sub(p, v[(k + n - 1) % n]);
            let e_out = sub(v[(k + 1) % n], p);
            // Left turn: a convex corner, whose outer join side is outward.
            let convex = cross(e_in, e_out) >= 0.0;
            // cos of half the turn: the mitre reaches h / cos from p.
            let cos_half = if ml > 0.0 {
                (m.0 * n0.0 + m.1 * n0.1) / ml
            } else {
                0.0
            };
            let mitre_ok = cos_half > 0.0 && 1.0 / cos_half <= MITRE_LIMIT;
            let at = |s: f64, dir: (f64, f64), len: f64| {
                SurfacePoint::new(p.x + s * len * dir.0, p.y + s * len * dir.1)
            };
            let mitre = |s: f64| {
                let d = (m.0 / ml, m.1 / ml);
                at(s, d, h / cos_half)
            };
            let bevel = |s: f64| [at(s, n0, h), at(s, n1, h)];
            let mut span = [(0, 0); 2];
            for (side, (s, loop_, outer_side)) in
                [(1.0, &mut outer, convex), (-1.0, &mut inner, !convex)]
                    .into_iter()
                    .enumerate()
            {
                let first = loop_.len();
                if mitre_ok {
                    loop_.push(mitre(s));
                } else if outer_side {
                    loop_.extend(bevel(s));
                } else if cos_half > 0.0 {
                    loop_.push(mitre(s));
                } else {
                    return Err(OutlineError::TooWide);
                }
                span[side] = (first, loop_.len() - 1);
            }
            spans.push(span);
        }
        // Each offset edge runs from the last point of vertex k to the
        // first of vertex k + 1 and must keep edge k's direction.
        for k in 0..n {
            let e = sub(v[(k + 1) % n], v[k]);
            for (side, l) in [&outer, &inner].into_iter().enumerate() {
                let (a, b) = (l[spans[k][side].1], l[spans[(k + 1) % n][side].0]);
                let d = sub(b, a);
                let along = d.0 * e.0 + d.1 * e.1;
                if along.is_nan() || along <= 0.0 {
                    return Err(OutlineError::TooWide);
                }
            }
        }
        let band = OutlineBand {
            vertices: v,
            width_m,
            outer,
            inner,
        };
        band.check_folds()?;
        Ok(band)
    }

    /// Each offset loop must be simple, and the inner loop must keep the
    /// polygon's winding and enclose less than it (a fold means the width is
    /// too large).
    fn check_folds(&self) -> Result<(), OutlineError> {
        for l in [&self.outer, &self.inner] {
            for i in 0..l.len() {
                if l[i].distance(l[(i + 1) % l.len()]) < MIN_OUTLINE_EDGE_M {
                    return Err(OutlineError::TooWide);
                }
            }
            if simple(l).is_err() {
                return Err(OutlineError::TooWide);
            }
        }
        let (a_in, a_mid, a_out) = (
            area_x2(&self.inner),
            area_x2(&self.vertices),
            area_x2(&self.outer),
        );
        if !(a_in > 0.0 && a_in < a_mid && a_mid < a_out) {
            return Err(OutlineError::TooWide);
        }
        Ok(())
    }

    /// Every boundary point of the band (both loops): the band's extreme
    /// points in any direction are among them.
    pub fn boundary(&self) -> impl Iterator<Item = SurfacePoint> + '_ {
        self.outer.iter().chain(self.inner.iter()).copied()
    }

    /// The axis-aligned box around the band.
    pub fn bounds(&self) -> FieldExtent {
        let mut e = FieldExtent {
            x_min_m: f64::INFINITY,
            x_max_m: f64::NEG_INFINITY,
            y_min_m: f64::INFINITY,
            y_max_m: f64::NEG_INFINITY,
        };
        for p in &self.outer {
            e.x_min_m = e.x_min_m.min(p.x);
            e.x_max_m = e.x_max_m.max(p.x);
            e.y_min_m = e.y_min_m.min(p.y);
            e.y_max_m = e.y_max_m.max(p.y);
        }
        e
    }

    /// Whether `p` lies in the band (between the loops, boundary included).
    pub fn contains(&self, p: SurfacePoint) -> bool {
        inside(&self.outer, p) && !strictly_inside(&self.inner, p)
    }
}

/// Even-odd point-in-polygon, boundary counted inside.
fn inside(poly: &[SurfacePoint], p: SurfacePoint) -> bool {
    on_boundary(poly, p) || strictly_inside(poly, p)
}

fn on_boundary(poly: &[SurfacePoint], p: SurfacePoint) -> bool {
    let n = poly.len();
    (0..n).any(|k| segments_meet(poly[k], poly[(k + 1) % n], p, p))
}

fn strictly_inside(poly: &[SurfacePoint], p: SurfacePoint) -> bool {
    if on_boundary(poly, p) {
        return false;
    }
    let n = poly.len();
    let mut c = false;
    for k in 0..n {
        let (a, b) = (poly[k], poly[(k + 1) % n]);
        if (a.y > p.y) != (b.y > p.y) {
            let x = a.x + (p.y - a.y) * (b.x - a.x) / (b.y - a.y);
            if p.x < x {
                c = !c;
            }
        }
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pts(v: &[(f64, f64)]) -> Vec<SurfacePoint> {
        v.iter().map(|&(x, y)| SurfacePoint::new(x, y)).collect()
    }

    fn near(a: SurfacePoint, b: (f64, f64)) -> bool {
        (a.x - b.0).abs() < 1e-12 && (a.y - b.1).abs() < 1e-12
    }

    #[test]
    fn a_box_gets_mitred_corners_on_both_sides_in_either_winding() {
        let ccw = pts(&[(0.0, 0.0), (2.0, 0.0), (2.0, 1.0), (0.0, 1.0)]);
        let mut cw = ccw.clone();
        cw.reverse();
        for v in [ccw, cw] {
            let b = OutlineBand::new(&v, 0.2).unwrap();
            assert_eq!(b.outer.len(), 4);
            assert_eq!(b.inner.len(), 4);
            assert!(near(b.vertices[0], (0.0, 0.0)));
            assert!(near(b.outer[0], (-0.1, -0.1)));
            assert!(near(b.inner[0], (0.1, 0.1)));
            assert!(near(b.outer[2], (2.1, 1.1)));
            assert!(near(b.inner[2], (1.9, 0.9)));
            let e = b.bounds();
            assert!((e.x_min_m + 0.1).abs() < 1e-12 && (e.y_max_m - 1.1).abs() < 1e-12);
            assert!(b.contains(SurfacePoint::new(1.0, 0.05)));
            assert!(b.contains(SurfacePoint::new(1.0, -0.1)), "edge of the band");
            assert!(!b.contains(SurfacePoint::new(1.0, 0.5)), "the hole");
            assert!(!b.contains(SurfacePoint::new(1.0, -0.11)));
        }
    }

    /// A corner sharper than the limit (mitre ratio 1/sin(θ/2) > 4, θ the
    /// corner angle: θ below about 29 degrees) is bevelled on its outer
    /// side only; the inner side keeps its mitre.
    #[test]
    fn a_sharp_corner_is_bevelled_on_the_outer_side() {
        // Apex at (10, 0); the corner angle there is 2 atan(1 / 10), about
        // 11.4 degrees, so the mitre ratio is about 10.
        let v = pts(&[(0.0, -1.0), (10.0, 0.0), (0.0, 1.0)]);
        let b = OutlineBand::new(&v, 0.05).unwrap();
        assert_eq!(b.outer.len(), 4, "one bevel at the apex");
        assert_eq!(b.inner.len(), 3);
        // The bevel's two points are the apex offset along each edge normal.
        let h = 0.025;
        let k = b.outer.iter().position(|p| p.x > 10.0 - 1e-9).unwrap();
        for p in &b.outer[k..k + 2] {
            assert!(((p.x - 10.0).hypot(p.y) - h).abs() < 1e-12);
        }
        // The blunt corners (about 84 degrees) are mitred.
        let r = 1.0 / (0.5 * (2.0 * (1.0_f64 / 10.0).atan() + std::f64::consts::PI) / 2.0).sin();
        assert!(r < MITRE_LIMIT);
    }

    #[test]
    fn exactly_at_the_limit_is_still_a_mitre() {
        // Corner angle θ with 1 / sin(θ / 2) = 4.
        let half = (0.25_f64).asin();
        let (s, c) = half.sin_cos();
        let v = pts(&[(-c * 5.0, -s * 5.0), (0.0, 0.0), (-c * 5.0, s * 5.0)]);
        let b = OutlineBand::new(&v, 0.01).unwrap();
        assert_eq!(b.outer.len() + b.inner.len(), 6, "no bevel at ratio 4");
    }

    #[test]
    fn a_concave_corner_bevels_its_inner_loop() {
        // A deep, narrow notch: the reflex vertex at (5, 0.6) has a corner
        // angle of about 13 degrees on the outside of the polygon (mitre
        // ratio about 8.8), so the join's outer side there, which is the
        // inner loop, is bevelled.
        let v = pts(&[
            (0.0, 0.0),
            (10.0, 0.0),
            (10.0, 5.0),
            (5.5, 5.0),
            (5.0, 0.6),
            (4.5, 5.0),
            (0.0, 5.0),
        ]);
        let b = OutlineBand::new(&v, 0.1).unwrap();
        assert_eq!(b.outer.len(), 7);
        assert_eq!(b.inner.len(), 8);
    }

    #[test]
    fn bad_polygons_and_widths_are_refused() {
        let ok = pts(&[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]);
        assert_eq!(
            OutlineBand::new(&ok[..2], 0.1),
            Err(OutlineError::VertexCount)
        );
        let many: Vec<SurfacePoint> = (0..65)
            .map(|k| {
                let t = k as f64 / 65.0 * std::f64::consts::TAU;
                SurfacePoint::new(t.cos(), t.sin())
            })
            .collect();
        assert_eq!(
            OutlineBand::new(&many, 0.01),
            Err(OutlineError::VertexCount)
        );
        assert!(OutlineBand::new(&many[..64], 0.01).is_ok());
        assert_eq!(OutlineBand::new(&ok, 0.0), Err(OutlineError::BadWidth));
        assert_eq!(
            OutlineBand::new(&ok, f64::NAN),
            Err(OutlineError::NotFinite)
        );
        let rep = pts(&[(0.0, 0.0), (0.0, 0.0), (1.0, 1.0), (0.0, 1.0)]);
        assert_eq!(
            OutlineBand::new(&rep, 0.1),
            Err(OutlineError::RepeatedVertex(0))
        );
        let bow = pts(&[(0.0, 0.0), (1.0, 1.0), (1.0, 0.0), (0.0, 1.0)]);
        assert!(matches!(
            OutlineBand::new(&bow, 0.1),
            Err(OutlineError::SelfIntersecting(..))
        ));
        let flat = pts(&[(0.0, 0.0), (1.0, 0.0), (2.0, 0.0)]);
        assert!(OutlineBand::new(&flat, 0.1).is_err());
        let spike = pts(&[(0.0, 0.0), (2.0, 0.0), (1.0, 0.0), (1.0, 1.0)]);
        assert!(OutlineBand::new(&spike, 0.1).is_err());
        assert_eq!(OutlineBand::new(&ok, 1.2), Err(OutlineError::TooWide));
        assert!(OutlineBand::new(&ok, 0.9).is_ok());
    }
}
