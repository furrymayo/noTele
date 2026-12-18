//! A locked shot's floor e95 map from the full joint covariance (D-054).
//!
//! The marginal (pan, tilt, ln focal) block alone throws away the
//! correlations between the pose and the parameters a single framing cannot
//! separate (principal point, nodal offset, mount): those trade against each
//! other, but the image of the floor the shot observed is pinned whatever
//! the split. Propagating every free parameter with its correlations gives
//! the linearised error of where a floor point lands in this shot's image,
//! mapped back to the floor (SPEC §8.2 2D area rule). Values exist only
//! inside the convex hull of the floor positions of the shot's own
//! calibration observations; there is no evidence beyond it.
use super::super::lm;
use super::joint::Joint;
use super::observation::{intersect, surface};
use crate::camera::{CameraModel, Projection};
use crate::gate::fixed::{FLOOR_E95_STEP_M, FloorE95Map};

/// `sqrt(5.991)`: the 2D 95 % radius factor of SPEC §8.2.
const R95: f64 = 2.447_746_830_680_816;

pub(super) fn floor_e95(
    joint: &Joint<'_>,
    fit: &lm::Fit,
    covariance: &[Vec<f64>],
    frames: &[usize],
) -> Option<FloorE95Map> {
    let x = &fit.x;
    let (h, width) = (x[6], joint.input.crown_half_width_m);
    let first = *frames.first()?;
    let cam = joint.camera(x, first);
    // Floor positions of the shot's own active observations.
    let mut hits = Vec::new();
    for &i in frames {
        let f = &joint.frames[i];
        let c = joint.camera(x, i);
        for &(o, _) in &f.active {
            let obs = &joint.input.frames[f.source].obs[o];
            if let Some(p) = intersect(&c, obs.px, h, width) {
                hits.push([p.x, p.y]);
            }
        }
    }
    let hull = convex_hull(hits);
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
    // Image Jacobian of every node with respect to every free parameter
    // (central differences with the joint fit's own steps).
    let free: Vec<usize> = (0..joint.steps.len())
        .filter(|&p| joint.steps[p] > 0.0)
        .collect();
    if covariance.len() != free.len() {
        return None;
    }
    let project = |c: &CameraModel, crown: f64, p: [f64; 2]| c.project(surface(p, crown, width));
    let mut jac = vec![vec![[0.0; 2]; free.len()]; nodes.len()];
    let mut ok = vec![true; nodes.len()];
    for (k, &p) in free.iter().enumerate() {
        let d = joint.steps[p];
        let mut plus = x.clone();
        let mut minus = x.clone();
        plus[p] += d;
        minus[p] -= d;
        let (cp, cm) = (joint.camera(&plus, first), joint.camera(&minus, first));
        for (n, node) in nodes.iter().enumerate() {
            if !inside[n] || !ok[n] {
                continue;
            }
            match (project(&cp, plus[6], *node), project(&cm, minus[6], *node)) {
                (Some(a), Some(b)) => {
                    jac[n][k] = [(a.u - b.u) / (2.0 * d), (a.v - b.v) / (2.0 * d)];
                }
                _ => ok[n] = false,
            }
        }
    }
    let e95_m = nodes
        .iter()
        .enumerate()
        .map(|(n, node)| {
            if !inside[n] || !ok[n] {
                return f64::INFINITY;
            }
            node_e95(&cam, h, width, *node, &jac[n], covariance).unwrap_or(f64::INFINITY)
        })
        .collect();
    Some(FloorE95Map {
        x0_m: x0,
        y0_m: y0,
        step_m: step,
        nx,
        ny,
        e95_m,
    })
}

/// SPEC §8.2 at one node: image covariance `J C J^T` mapped to the floor
/// through the local floor-to-image Jacobian; `2.448 sqrt(larger eigenvalue)`.
fn node_e95(
    cam: &CameraModel,
    h: f64,
    width: f64,
    at: [f64; 2],
    j: &[[f64; 2]],
    c: &[Vec<f64>],
) -> Option<f64> {
    let d = 1e-3;
    let mut g = [[0.0; 2]; 2];
    for k in 0..2 {
        let (dx, dy) = if k == 0 { (d, 0.0) } else { (0.0, d) };
        let p = cam.project(surface([at[0] + dx, at[1] + dy], h, width))?;
        let m = cam.project(surface([at[0] - dx, at[1] - dy], h, width))?;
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
    let mean = 0.5 * (s[0][0] + s[1][1]);
    let spread = (0.25 * (s[0][0] - s[1][1]).powi(2) + s[0][1] * s[1][0])
        .max(0.0)
        .sqrt();
    let v = R95 * (mean + spread).max(0.0).sqrt();
    v.is_finite().then_some(v)
}

/// Andrew's monotone chain; counter-clockwise, no repeated end point.
fn convex_hull(mut pts: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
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
fn in_hull(hull: &[[f64; 2]], p: [f64; 2]) -> bool {
    let n = hull.len();
    (0..n).all(|k| {
        let (a, b) = (hull[k], hull[(k + 1) % n]);
        (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]) >= -1e-9
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hull_and_inside() {
        let h = convex_hull(vec![
            [0.0, 0.0],
            [1.0, 0.0],
            [1.0, 1.0],
            [0.0, 1.0],
            [0.5, 0.5],
            [0.5, 0.0],
        ]);
        assert_eq!(h.len(), 4);
        assert!(in_hull(&h, [0.5, 0.5]));
        assert!(in_hull(&h, [1.0, 1.0]));
        assert!(!in_hull(&h, [1.01, 0.5]));
        // An L of points: the hull is the triangle, not the bounding box.
        let l = convex_hull(vec![
            [0.0, 0.0],
            [2.0, 0.0],
            [0.0, 2.0],
            [1.0, 0.0],
            [0.0, 1.0],
        ]);
        assert_eq!(l.len(), 3);
        assert!(!in_hull(&l, [1.5, 1.5]));
    }
}
