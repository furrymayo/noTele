//! Confidence maps of a calibrated reference framing on the floor and on
//! surface planes, and the height evidence rule (card MB-04; SPEC §8.2,
//! §21.4; D-054 a).
//!
//! A map holds, at each node of a grid, the 95 % radius of the in-surface
//! error of where the calibrated camera draws that surface point: the full
//! joint covariance of every calibrated parameter (cameras, mount, principal
//! point, distortion, nuisance offsets, solved planes and priors) pushed
//! through the node's image position by central differences and mapped back
//! into the surface through the local surface-to-image Jacobian,
//! `R95 * sqrt(largest eigenvalue)` with `R95 = sqrt(5.991)`. A node with no
//! evidence is infinite and a lookup takes the largest of the four
//! surrounding nodes (D-054 a): the floor map is the fixed-pose path's
//! [`FloorE95Map`], and a plane map is the same grid in the plane's `(u, v)`.
//!
//! **Height rule** (SPEC §21.4, replacing the 3D hull): a plane node is
//! evidenced only when its ground footprint lies inside the ground hull of
//! the reference's own observations, its height above the ground is at most
//! the plane's `v_max`, and its value comes from the full joint covariance.
//! A graphic's `e95_m` on a plane is `FIXED_E95_SAFETY` times the largest
//! lookup over its samples (outline every 0.1 m, interior every 0.25 m, both
//! at least every eighth of the graphic's smaller side), infinite when any
//! sample is outside.

use crate::camera::{CameraModel, Projection};
use crate::field::SurfacePlane;
use crate::gate::fixed::{
    FIXED_E95_SAFETY, FLOOR_E95_STEP_M, FloorE95Map, INTERIOR_STEP_M, OUTLINE_STEP_M,
};
use crate::geometry::{FieldPoint, ImagePoint, SurfacePoint};

/// `sqrt(5.991)`: the 2D 95 % radius factor of SPEC §8.2.
pub const R95: f64 = 2.447_746_830_680_816;

/// A footprint within this distance of the ground hull counts as inside
/// (a vertical face's footprint is its foot line, which is the hull's own
/// edge where the foot was observed), metres.
pub const HULL_TOLERANCE_M: f64 = 1e-6;

/// SPEC §8.2 at one node: image covariance `J C J^T` mapped to the surface
/// through the local surface-to-image Jacobian of `project` (a surface
/// coordinate to its image position); `2.448 sqrt(larger eigenvalue)`.
pub fn node_e95(
    project: impl Fn([f64; 2]) -> Option<ImagePoint>,
    at: [f64; 2],
    j: &[[f64; 2]],
    c: &[Vec<f64>],
) -> Option<f64> {
    let d = 1e-3;
    let mut g = [[0.0; 2]; 2];
    for k in 0..2 {
        let (dx, dy) = if k == 0 { (d, 0.0) } else { (0.0, d) };
        let p = project([at[0] + dx, at[1] + dy])?;
        let m = project([at[0] - dx, at[1] - dy])?;
        g[0][k] = (p.u - m.u) / (2.0 * d);
        g[1][k] = (p.v - m.v) / (2.0 * d);
    }
    let det = g[0][0] * g[1][1] - g[0][1] * g[1][0];
    if det.abs().partial_cmp(&1e-12) != Some(std::cmp::Ordering::Greater) {
        return None;
    }
    let inv = [
        [g[1][1] / det, -g[0][1] / det],
        [-g[1][0] / det, g[0][0] / det],
    ];
    // A = G^-1 J (2 x P); floor covariance S = A C A^T.
    let a: Vec<[f64; 2]> = j
        .iter()
        .map(|col| {
            [
                inv[0][0] * col[0] + inv[0][1] * col[1],
                inv[1][0] * col[0] + inv[1][1] * col[1],
            ]
        })
        .collect();
    let s = surface_covariance(&a, c);
    let mean = 0.5 * (s[0][0] + s[1][1]);
    let spread = (0.25 * (s[0][0] - s[1][1]).powi(2) + s[0][1] * s[1][0])
        .max(0.0)
        .sqrt();
    let v = R95 * (mean + spread).max(0.0).sqrt();
    v.is_finite().then_some(v)
}

/// `S = A C Aᵀ` for a 2 x P sensitivity `A` (given as P columns).
pub fn surface_covariance(a: &[[f64; 2]], c: &[Vec<f64>]) -> [[f64; 2]; 2] {
    let mut s = [[0.0; 2]; 2];
    for (p, ap) in a.iter().enumerate() {
        let mut ca = [0.0; 2];
        for (q, aq) in a.iter().enumerate() {
            ca[0] += c[p][q] * aq[0];
            ca[1] += c[p][q] * aq[1];
        }
        for r in 0..2 {
            for t in 0..2 {
                s[r][t] += ap[r] * ca[t];
            }
        }
    }
    s
}

/// Andrew's monotone chain; counter-clockwise, no repeated end point.
pub fn convex_hull(mut pts: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    pts.retain(|p| p[0].is_finite() && p[1].is_finite());
    pts.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }
    let cross = |o: [f64; 2], a: [f64; 2], b: [f64; 2]| {
        (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0])
    };
    let mut lower: Vec<[f64; 2]> = Vec::new();
    for &p in &pts {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0.0 {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper: Vec<[f64; 2]> = Vec::new();
    for &p in pts.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0.0 {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

/// Inside or on a counter-clockwise convex polygon.
pub fn in_hull(hull: &[[f64; 2]], p: [f64; 2]) -> bool {
    let n = hull.len();
    (0..n).all(|k| {
        let (a, b) = (hull[k], hull[(k + 1) % n]);
        (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]) >= -1e-9
    })
}

/// Inside a counter-clockwise convex polygon or within `tol_m` of it.
pub fn near_hull(hull: &[[f64; 2]], p: [f64; 2], tol_m: f64) -> bool {
    let n = hull.len();
    n >= 3
        && (0..n).all(|k| {
            let (a, b) = (hull[k], hull[(k + 1) % n]);
            let len = (b[0] - a[0]).hypot(b[1] - a[1]);
            len > 0.0
                && ((b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])) / len >= -tol_m
        })
}

/// The calibrated parameters and their joint covariance (every parameter
/// free, in the covariance's order) with the difference step of each.
pub struct JointCovariance<'a> {
    pub x: &'a [f64],
    pub steps: &'a [f64],
    pub covariance: &'a [Vec<f64>],
}

/// Where a parameter vector puts the camera and (for a plane map) the plane.
pub trait World {
    fn camera(&self, x: &[f64]) -> Option<CameraModel>;
    /// `None` for the ground.
    fn plane(&self, x: &[f64]) -> Option<Option<SurfacePlane>>;
}

/// The evidence rule of a plane map (SPEC §21.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HeightRule {
    /// The proposed rule: the footprint in the ground hull, the height at
    /// most the plane's `v_max`, the full joint covariance.
    Footprint,
}

/// The ground hull of a reference's observation footprints.
pub fn ground_hull(footprints: &[[f64; 2]]) -> Vec<[f64; 2]> {
    convex_hull(footprints.to_vec())
}

fn surface_point(plane: Option<&SurfacePlane>, p: [f64; 2]) -> FieldPoint {
    match plane {
        Some(pl) => pl.point(SurfacePoint::new(p[0], p[1])),
        None => FieldPoint::new(p[0], p[1], 0.0),
    }
}

/// The node values of one map: nodes in the surface's coordinates, the
/// evidenced flags, the world at the solution and its perturbations.
fn values(
    joint: &JointCovariance<'_>,
    world: &dyn World,
    nodes: &[[f64; 2]],
    evidenced: &[bool],
) -> Option<Vec<f64>> {
    let n = joint.x.len();
    if joint.steps.len() != n || joint.covariance.len() != n {
        return None;
    }
    let cam = world.camera(joint.x)?;
    let plane = world.plane(joint.x)?;
    let mut jac = vec![vec![[0.0; 2]; n]; nodes.len()];
    let mut ok = evidenced.to_vec();
    let mut plus = joint.x.to_vec();
    let mut minus = joint.x.to_vec();
    for k in 0..n {
        let d = joint.steps[k];
        plus[k] = joint.x[k] + d;
        minus[k] = joint.x[k] - d;
        let (cp, cm) = (world.camera(&plus), world.camera(&minus));
        let (pp, pm) = (world.plane(&plus), world.plane(&minus));
        plus[k] = joint.x[k];
        minus[k] = joint.x[k];
        let (Some(cp), Some(cm), Some(pp), Some(pm)) = (cp, cm, pp, pm) else {
            return None;
        };
        for (i, node) in nodes.iter().enumerate() {
            if !ok[i] {
                continue;
            }
            match (
                cp.project(surface_point(pp.as_ref(), *node)),
                cm.project(surface_point(pm.as_ref(), *node)),
            ) {
                (Some(a), Some(b)) => {
                    jac[i][k] = [(a.u - b.u) / (2.0 * d), (a.v - b.v) / (2.0 * d)]
                }
                _ => ok[i] = false,
            }
        }
    }
    Some(
        nodes
            .iter()
            .enumerate()
            .map(|(i, node)| {
                if !ok[i] {
                    return f64::INFINITY;
                }
                node_e95(
                    |p| cam.project(surface_point(plane.as_ref(), p)),
                    *node,
                    &jac[i],
                    joint.covariance,
                )
                .unwrap_or(f64::INFINITY)
            })
            .collect(),
    )
}

/// A reference's floor map (D-054 a): 0.25 m nodes over its ground hull,
/// infinite outside it.
pub fn floor_map(
    joint: &JointCovariance<'_>,
    world: &dyn World,
    footprints: &[[f64; 2]],
) -> Option<FloorE95Map> {
    let hull = ground_hull(footprints);
    if hull.len() < 3 {
        return None;
    }
    let step = FLOOR_E95_STEP_M;
    let (mut bx0, mut bx1, mut by0, mut by1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for p in &hull {
        bx0 = bx0.min(p[0]);
        bx1 = bx1.max(p[0]);
        by0 = by0.min(p[1]);
        by1 = by1.max(p[1]);
    }
    let x0 = (bx0 / step).floor() * step;
    let y0 = (by0 / step).floor() * step;
    let nx = ((bx1 - x0) / step).ceil() as u32 + 1;
    let ny = ((by1 - y0) / step).ceil() as u32 + 1;
    let nodes: Vec<[f64; 2]> = (0..ny)
        .flat_map(|j| (0..nx).map(move |i| [x0 + f64::from(i) * step, y0 + f64::from(j) * step]))
        .collect();
    let inside: Vec<bool> = nodes.iter().map(|p| in_hull(&hull, *p)).collect();
    Some(FloorE95Map {
        x0_m: x0,
        y0_m: y0,
        step_m: step,
        nx,
        ny,
        e95_m: values(joint, world, &nodes, &inside)?,
    })
}

/// Node spacing of a plane map: `min(0.25 m, 1/8 of the smaller extent)`.
pub fn plane_step(plane: &SurfacePlane) -> f64 {
    let smaller = plane.length_m().min(plane.v_max_m - plane.v_min_m);
    FLOOR_E95_STEP_M.min(smaller / 8.0)
}

/// Whether a plane node is evidenced under `rule`.
pub fn plane_node_evidenced(
    rule: HeightRule,
    plane: &SurfacePlane,
    hull: &[[f64; 2]],
    uv: [f64; 2],
) -> bool {
    match rule {
        HeightRule::Footprint => {
            let p = plane.point(SurfacePoint::new(uv[0], uv[1]));
            near_hull(hull, [p.x, p.y], HULL_TOLERANCE_M) && p.z <= plane.v_max_m + 1e-9
        }
    }
}

/// A reference's map on a plane (SPEC §21.4): nodes over the plane's extent
/// in its `(u, v)` at [`plane_step`], evidenced by `rule` against the
/// reference's ground hull; the grid's `x`/`y` are the plane's `u`/`v`.
pub fn plane_map(
    joint: &JointCovariance<'_>,
    world: &dyn World,
    footprints: &[[f64; 2]],
    rule: HeightRule,
) -> Option<FloorE95Map> {
    let plane = world.plane(joint.x)??;
    let hull = ground_hull(footprints);
    if hull.len() < 3 {
        return None;
    }
    let step = plane_step(&plane);
    if !(step.is_finite() && step > 0.0) {
        return None;
    }
    let (u0, v0) = (0.0, plane.v_min_m);
    let nx = (plane.length_m() / step + 1e-9).floor() as u32 + 1;
    let ny = ((plane.v_max_m - plane.v_min_m) / step + 1e-9).floor() as u32 + 1;
    let nodes: Vec<[f64; 2]> = (0..ny)
        .flat_map(|j| (0..nx).map(move |i| [u0 + f64::from(i) * step, v0 + f64::from(j) * step]))
        .collect();
    let evidenced: Vec<bool> = nodes
        .iter()
        .map(|uv| plane_node_evidenced(rule, &plane, &hull, *uv))
        .collect();
    Some(FloorE95Map {
        x0_m: u0,
        y0_m: v0,
        step_m: step,
        nx,
        ny,
        e95_m: values(joint, world, &nodes, &evidenced)?,
    })
}

/// The in-surface 2 x 2 covariance at one surface point and its sensitivity
/// to every parameter (for the error budget): `A = G⁻¹ J`, as P columns.
pub fn sensitivity(
    joint: &JointCovariance<'_>,
    world: &dyn World,
    at: [f64; 2],
) -> Option<Vec<[f64; 2]>> {
    let n = joint.x.len();
    let cam = world.camera(joint.x)?;
    let plane = world.plane(joint.x)?;
    let mut j = vec![[0.0; 2]; n];
    let mut plus = joint.x.to_vec();
    let mut minus = joint.x.to_vec();
    for (k, jk) in j.iter_mut().enumerate() {
        let d = joint.steps[k];
        plus[k] = joint.x[k] + d;
        minus[k] = joint.x[k] - d;
        let a = world
            .camera(&plus)
            .zip(world.plane(&plus))
            .and_then(|(c, p)| c.project(surface_point(p.as_ref(), at)));
        let b = world
            .camera(&minus)
            .zip(world.plane(&minus))
            .and_then(|(c, p)| c.project(surface_point(p.as_ref(), at)));
        plus[k] = joint.x[k];
        minus[k] = joint.x[k];
        let (a, b) = (a?, b?);
        *jk = [(a.u - b.u) / (2.0 * d), (a.v - b.v) / (2.0 * d)];
    }
    let d = 1e-3;
    let mut g = [[0.0; 2]; 2];
    for k in 0..2 {
        let (dx, dy) = if k == 0 { (d, 0.0) } else { (0.0, d) };
        let p = cam.project(surface_point(plane.as_ref(), [at[0] + dx, at[1] + dy]))?;
        let m = cam.project(surface_point(plane.as_ref(), [at[0] - dx, at[1] - dy]))?;
        g[0][k] = (p.u - m.u) / (2.0 * d);
        g[1][k] = (p.v - m.v) / (2.0 * d);
    }
    let det = g[0][0] * g[1][1] - g[0][1] * g[1][0];
    if det.abs().partial_cmp(&1e-12) != Some(std::cmp::Ordering::Greater) {
        return None;
    }
    let inv = [
        [g[1][1] / det, -g[0][1] / det],
        [-g[1][0] / det, g[0][0] / det],
    ];
    Some(
        j.iter()
            .map(|col| {
                [
                    inv[0][0] * col[0] + inv[0][1] * col[1],
                    inv[1][0] * col[0] + inv[1][1] * col[1],
                ]
            })
            .collect(),
    )
}

/// Each source's share of the variance at one surface point, along the
/// direction of the total covariance's largest eigenvalue; the shares sum
/// to 1 (the sources sum to the total).
pub fn variance_shares(a: &[[f64; 2]], parts: &[(String, &[Vec<f64>])]) -> Vec<(String, f64)> {
    let total = parts.iter().fold([[0.0; 2]; 2], |acc, (_, m)| {
        let s = surface_covariance(a, m);
        [
            [acc[0][0] + s[0][0], acc[0][1] + s[0][1]],
            [acc[1][0] + s[1][0], acc[1][1] + s[1][1]],
        ]
    });
    let (a11, a12, a22) = (total[0][0], 0.5 * (total[0][1] + total[1][0]), total[1][1]);
    let l = 0.5 * (a11 + a22) + (0.25 * (a11 - a22).powi(2) + a12 * a12).sqrt();
    let e = if a12.abs() > 1e-300 {
        let v = [a12, l - a11];
        let n = v[0].hypot(v[1]);
        [v[0] / n, v[1] / n]
    } else if a11 >= a22 {
        [1.0, 0.0]
    } else {
        [0.0, 1.0]
    };
    let along = |s: [[f64; 2]; 2]| {
        e[0] * e[0] * s[0][0] + e[0] * e[1] * (s[0][1] + s[1][0]) + e[1] * e[1] * s[1][1]
    };
    let denom = along(total).max(f64::MIN_POSITIVE);
    parts
        .iter()
        .map(|(name, m)| (name.clone(), along(surface_covariance(a, m)) / denom))
        .collect()
}

/// Sample points of a filled polygon on a plane (SPEC §21.4): its outline
/// every `min(0.1 m, s/8)` (vertices included) and an interior grid every
/// `min(0.25 m, s/8)`, `s` the polygon's smaller bounding side.
pub fn plane_area_samples(vertices: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut out = Vec::new();
    let n = vertices.len();
    if n == 0 {
        return out;
    }
    let (mut x0, mut x1, mut y0, mut y1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
    for v in vertices {
        x0 = x0.min(v[0]);
        x1 = x1.max(v[0]);
        y0 = y0.min(v[1]);
        y1 = y1.max(v[1]);
    }
    let smaller = (x1 - x0).min(y1 - y0).max(1e-6);
    let outline = OUTLINE_STEP_M.min(smaller / 8.0);
    let interior = INTERIOR_STEP_M.min(smaller / 8.0);
    for k in 0..n {
        let (a, b) = (vertices[k], vertices[(k + 1) % n]);
        let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2)).sqrt();
        let steps = (len / outline).ceil().max(1.0) as usize;
        for s in 0..steps {
            let t = s as f64 / steps as f64;
            out.push([a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]);
        }
    }
    let mut y = y0 + interior;
    while y < y1 {
        let mut x = x0 + interior;
        while x < x1 {
            if inside(vertices, [x, y]) {
                out.push([x, y]);
            }
            x += interior;
        }
        y += interior;
    }
    out
}

fn inside(poly: &[[f64; 2]], p: [f64; 2]) -> bool {
    let mut c = false;
    let n = poly.len();
    for k in 0..n {
        let (a, b) = (poly[k], poly[(k + n - 1) % n]);
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
        {
            c = !c;
        }
    }
    c
}

/// A graphic's `e95_m` on a plane: `FIXED_E95_SAFETY` times the largest
/// lookup over its samples, infinite with no map, no samples or any sample
/// outside the evidenced nodes (the fixed-pose rule, D-054 a, in `(u, v)`).
pub fn plane_graphic_e95_m(map: Option<&FloorE95Map>, samples_uv: &[[f64; 2]]) -> f64 {
    crate::gate::fixed::graphic_e95_m(map, samples_uv)
}

/// The published factor, for reports.
pub const SAFETY: f64 = FIXED_E95_SAFETY;

#[cfg(test)]
mod tests;
