//! The plate's actual colour support (R16 review, decision 1): the convex
//! hull of the plate's valid texel colours, computed once when the plate is
//! captured (`PlateCapture::finish`) and again, from the same hashed texels,
//! when a plate file is loaded (`Plate::parse`). It is derived data and is
//! never stored or updated separately, so it cannot drift from its plate.
//!
//! Why the hull is enough: for one lighting explanation the weighted
//! plate-range distance is a norm of an affine function of the plate colour,
//! hence convex in the colour, so its maximum over the plate's colours is
//! attained at a hull vertex. `draw` samples the plate bilinearly with
//! non-negative weights, so every drawn colour lies in the same hull.
//!
//! Exactness: colours are snapped to a 1/16-code grid and every hull
//! predicate is integer arithmetic (i128), so there is no floating-point
//! orientation error. The hull is then verified independently (a closed,
//! consistently oriented surface with every input colour on the inner side
//! of every face, or the planar/collinear equivalent); a hull that fails
//! verification is not used and the checked fit refuses for a missing
//! support. Each vertex stands for a cube of half-width
//! `SUPPORT_MARGIN_CODES` (grid snapping plus f32 interpolation in `draw`).
use super::*;
use std::collections::HashSet;

/// Grid steps per 10-bit code.
const GRID: f64 = 16.0;
/// Colours outside this range (codes) are not support-able plate colours.
const RANGE_CODES: [f64; 2] = [-1024.0, 2048.0];
/// Per-channel allowance around each vertex: 1/32 code of grid snapping plus
/// f32 rounding in the bilinear draw (well under 1e-3 code at 1023), with a
/// wide margin. Multiplied by the gain difference, it is a few hundredths of
/// a code in the distance.
pub const SUPPORT_MARGIN_CODES: f64 = 0.05;

#[derive(Clone, Debug, PartialEq)]
pub struct PlateSupport {
    vertices: Vec<[f64; 3]>,
    bounds: [[f64; 2]; 3],
    colours: usize,
}

impl PlateSupport {
    /// Hull vertices, in codes. Their convex hull contains every valid plate
    /// colour (to within `SUPPORT_MARGIN_CODES` per channel).
    pub fn vertices(&self) -> &[[f64; 3]] {
        &self.vertices
    }
    /// Per-channel colour range of the support; the vertices attain it.
    pub fn bounds(&self) -> [[f64; 2]; 3] {
        self.bounds
    }
    /// Distinct grid colours the hull was built from.
    pub fn colours(&self) -> usize {
        self.colours
    }
    /// Support of a captured plate's valid texels. `None` if the colours are
    /// out of range or the hull fails its own verification.
    pub fn of_plate(plate: &Plate) -> Option<Self> {
        Self::from_colours(
            plate
                .valid
                .iter()
                .enumerate()
                .filter(|(_, v)| **v == 1)
                .map(|(i, _)| [plate.y[i], plate.cb[i], plate.cr[i]]),
        )
    }
    /// Support of a view's own valid colours, for views that are not drawn
    /// from a `Plate` (hand-built test views, offline tools).
    pub fn of_view(view: &PlateView) -> Option<Self> {
        Self::from_colours(
            view.valid
                .iter()
                .enumerate()
                .filter(|(_, v)| **v == 1)
                .map(|(i, _)| [view.y[i], view.cb[i], view.cr[i]]),
        )
    }
    pub fn from_colours(colours: impl IntoIterator<Item = [f32; 3]>) -> Option<Self> {
        let mut points = Vec::new();
        for colour in colours {
            let mut q = [0_i64; 3];
            for (out, value) in q.iter_mut().zip(colour) {
                let value = f64::from(value);
                if !value.is_finite() || value < RANGE_CODES[0] || value > RANGE_CODES[1] {
                    return None;
                }
                *out = (value * GRID).round() as i64;
            }
            points.push(q);
        }
        points.sort_unstable();
        points.dedup();
        let indices = hull(&points)?;
        let vertices: Vec<[f64; 3]> = indices
            .iter()
            .map(|i| points[*i].map(|q| q as f64 / GRID))
            .collect();
        let mut bounds = [[f64::INFINITY, f64::NEG_INFINITY]; 3];
        for p in &points {
            for ch in 0..3 {
                let v = p[ch] as f64 / GRID;
                bounds[ch][0] = bounds[ch][0].min(v);
                bounds[ch][1] = bounds[ch][1].max(v);
            }
        }
        Some(Self {
            vertices,
            bounds,
            colours: points.len(),
        })
    }
}

type Q = [i64; 3];
fn sub(a: Q, b: Q) -> [i128; 3] {
    std::array::from_fn(|k| i128::from(a[k]) - i128::from(b[k]))
}
fn cross(u: [i128; 3], v: [i128; 3]) -> [i128; 3] {
    [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ]
}
fn dot(u: [i128; 3], v: [i128; 3]) -> i128 {
    u[0] * v[0] + u[1] * v[1] + u[2] * v[2]
}
fn wide(p: Q) -> [i128; 3] {
    p.map(i128::from)
}

#[derive(Clone, Copy)]
struct Face {
    v: [usize; 3],
    n: [i128; 3],
    d: i128,
}
impl Face {
    fn new(points: &[Q], v: [usize; 3]) -> Self {
        let n = cross(
            sub(points[v[1]], points[v[0]]),
            sub(points[v[2]], points[v[0]]),
        );
        Self {
            v,
            n,
            d: dot(n, wide(points[v[0]])),
        }
    }
    /// > 0: strictly outside (above) this face's plane.
    fn side(&self, p: Q) -> i128 {
        dot(self.n, wide(p)) - self.d
    }
}

/// Indices of a sound vertex set: the convex hull of the returned points
/// contains every point. Distinct, sorted input. `None` if empty or if the
/// constructed hull fails verification.
fn hull(points: &[Q]) -> Option<Vec<usize>> {
    let n = points.len();
    if n == 0 {
        return None;
    }
    if n == 1 {
        return Some(vec![0]);
    }
    let (a, b) = (0, 1);
    let u = sub(points[b], points[a]);
    let Some(c) = (2..n).find(|&i| cross(u, sub(points[i], points[a])) != [0; 3]) else {
        return collinear(points, a, b);
    };
    let normal = cross(u, sub(points[c], points[a]));
    let Some(d) = (2..n).find(|&i| dot(normal, sub(points[i], points[a])) != 0) else {
        return planar(points, normal);
    };
    spatial(points, [a, b, c, d])
}

fn collinear(points: &[Q], a: usize, b: usize) -> Option<Vec<usize>> {
    let u = sub(points[b], points[a]);
    let t = |i: usize| dot(u, sub(points[i], points[a]));
    let lo = (0..points.len()).min_by_key(|&i| t(i))?;
    let hi = (0..points.len()).max_by_key(|&i| t(i))?;
    // Verify: every point on the line through a and b.
    if (0..points.len()).any(|i| cross(u, sub(points[i], points[a])) != [0; 3]) {
        return None;
    }
    Some(if lo == hi { vec![lo] } else { vec![lo, hi] })
}

fn planar(points: &[Q], normal: [i128; 3]) -> Option<Vec<usize>> {
    // Drop the axis with the largest normal component: the projection onto
    // the other two axes is injective on the plane.
    let k = (0..3).max_by_key(|&k| normal[k].abs())?;
    let (x, y) = match k {
        0 => (1, 2),
        1 => (0, 2),
        _ => (0, 1),
    };
    let p2 = |i: usize| (i128::from(points[i][x]), i128::from(points[i][y]));
    let orient = |o: usize, a: usize, b: usize| {
        let (o, a, b) = (p2(o), p2(a), p2(b));
        (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
    };
    let mut order: Vec<usize> = (0..points.len()).collect();
    order.sort_by_key(|&i| p2(i));
    // Andrew's monotone chain, counter-clockwise, collinear points dropped.
    let mut chain: Vec<usize> = Vec::new();
    for pass in 0..2 {
        let start = chain.len();
        let iter: Box<dyn Iterator<Item = &usize>> = if pass == 0 {
            Box::new(order.iter())
        } else {
            Box::new(order.iter().rev())
        };
        for &i in iter {
            while chain.len() >= start + 2
                && orient(chain[chain.len() - 2], chain[chain.len() - 1], i) <= 0
            {
                chain.pop();
            }
            chain.push(i);
        }
        chain.pop();
    }
    if chain.len() < 3 {
        return None;
    }
    // Verify: coplanar, and inside or on every hull edge.
    let origin = points[chain[0]];
    for (i, point) in points.iter().enumerate() {
        if dot(normal, sub(*point, origin)) != 0 {
            return None;
        }
        for e in 0..chain.len() {
            if orient(chain[e], chain[(e + 1) % chain.len()], i) < 0 {
                return None;
            }
        }
    }
    Some(chain)
}

fn spatial(points: &[Q], tetra: [usize; 4]) -> Option<Vec<usize>> {
    let mut faces = Vec::new();
    for skip in 0..4 {
        let mut v = [0; 3];
        let mut k = 0;
        for (j, &t) in tetra.iter().enumerate() {
            if j != skip {
                v[k] = t;
                k += 1;
            }
        }
        let mut f = Face::new(points, v);
        if f.side(points[tetra[skip]]) > 0 {
            f = Face::new(points, [v[0], v[2], v[1]]);
        }
        faces.push(f);
    }
    // Insert extreme points first so most of the rest are rejected early.
    let mut order: Vec<usize> = Vec::new();
    let mut seeded = vec![false; points.len()];
    for t in tetra {
        seeded[t] = true;
    }
    for dx in -1..=1_i128 {
        for dy in -1..=1_i128 {
            for dz in -1..=1_i128 {
                if (dx, dy, dz) == (0, 0, 0) {
                    continue;
                }
                let dir = [dx, dy, dz];
                if let Some(i) = (0..points.len()).max_by_key(|&i| dot(dir, wide(points[i])))
                    && !seeded[i]
                {
                    seeded[i] = true;
                    order.push(i);
                }
            }
        }
    }
    order.extend((0..points.len()).filter(|i| !seeded[*i]));
    let mut visible_edges = HashSet::new();
    for p in order {
        let q = points[p];
        if faces.iter().all(|f| f.side(q) <= 0) {
            continue;
        }
        visible_edges.clear();
        for f in faces.iter().filter(|f| f.side(q) > 0) {
            for e in 0..3 {
                visible_edges.insert((f.v[e], f.v[(e + 1) % 3]));
            }
        }
        let horizon: Vec<(usize, usize)> = visible_edges
            .iter()
            .filter(|(a, b)| !visible_edges.contains(&(*b, *a)))
            .copied()
            .collect();
        faces.retain(|f| f.side(q) <= 0);
        for (a, b) in horizon {
            faces.push(Face::new(points, [a, b, p]));
        }
    }
    verify_spatial(points, &faces)
}

/// Independent soundness check of the constructed surface: closed and
/// consistently oriented (every directed edge has exactly one reverse twin),
/// no degenerate face, and every input point on the inner side of (or on)
/// every face plane. A closed, locally convex surface whose faces all keep
/// every point inside bounds exactly the hull of its vertices.
fn verify_spatial(points: &[Q], faces: &[Face]) -> Option<Vec<usize>> {
    let mut edges = HashSet::new();
    for f in faces {
        if f.n == [0; 3] {
            return None;
        }
        for e in 0..3 {
            if !edges.insert((f.v[e], f.v[(e + 1) % 3])) {
                return None;
            }
        }
    }
    if edges.iter().any(|(a, b)| !edges.contains(&(*b, *a))) {
        return None;
    }
    for p in points {
        if faces.iter().any(|f| f.side(*p) > 0) {
            return None;
        }
    }
    let mut vertices: Vec<usize> = faces.iter().flat_map(|f| f.v).collect();
    vertices.sort_unstable();
    vertices.dedup();
    Some(vertices)
}

#[cfg(test)]
#[path = "support_tests.rs"]
mod tests;
