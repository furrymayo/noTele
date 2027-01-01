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
use crate::confidence::{convex_hull, in_hull, node_e95};
use crate::gate::fixed::{FLOOR_E95_STEP_M, FloorE95Map};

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
            node_e95(
                |p| cam.project(surface(p, h, width)),
                *node,
                &jac[n],
                covariance,
            )
            .unwrap_or(f64::INFINITY)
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
