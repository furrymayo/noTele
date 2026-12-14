//! Truth-free coarse search and local three-parameter refinement.
use super::super::lm::{self, Problem};
use super::super::{CalInput, Observation};
use super::observation::{residual, rows};
use super::{camera, initial_mount, ptz};
use crate::camera::{CameraModel, RadialDistortion};
use crate::geometry::ImagePoint;
use std::f64::consts::{PI, TAU};

#[derive(Clone)]
pub(super) struct Local<'a> {
    pub cam: CameraModel,
    pub observations: Vec<&'a Observation>,
    pub height: f64,
    pub half_width: f64,
    pub cap: bool,
    pub profile: Option<&'a crate::camera::LensProfile>,
    pub surface: Option<&'a crate::field::SurfaceModel>,
}

impl Local<'_> {
    fn at(&self, x: &[f64]) -> CameraModel {
        let mut cam = self.cam.clone();
        cam.pose.ptz = ptz(x);
        if let Some(profile) = self.profile {
            let f = cam
                .pose
                .ptz
                .focal_px
                .clamp(profile.focal_range_px.0, profile.focal_range_px.1);
            if let Some(k) = profile.distortion_at(f) {
                cam.pose.distortion = k;
            }
        }
        cam
    }

    pub fn residual(&self, cam: &CameraModel, obs: &Observation) -> Option<([f64; 2], usize)> {
        if let Some(surface) = self.surface {
            super::observation::residual_on_surface(cam, obs, surface)
        } else {
            residual(cam, obs, self.height, self.half_width)
        }
    }
}

impl Problem for Local<'_> {
    fn residuals(&self, x: &[f64], _: Option<usize>, _: &[f64]) -> Vec<f64> {
        let cam = self.at(x);
        let mut r = Vec::new();
        for o in &self.observations {
            let (v, n) = self.residual(&cam, o).unwrap_or(([50.0; 2], rows(o)));
            r.extend(
                v[..n]
                    .iter()
                    .map(|v| if self.cap { v.clamp(-50.0, 50.0) } else { *v }),
            );
        }
        r
    }
}

fn cost(local: &Local<'_>, cam: &CameraModel, obs: &[&Observation], cutoff: f64) -> f64 {
    let mut cost = 0.0;
    for o in obs {
        let (v, n) = local.residual(cam, o).unwrap_or(([50.0; 2], rows(o)));
        cost += v[..n].iter().map(|r| (r * r).min(2500.0)).sum::<f64>();
        if cost >= cutoff {
            break;
        }
    }
    cost
}

// With fixed distortion, a point's projected pixel is affine in focal. On
// the flat undistorted initial model, a supporting straight line's signed
// distance is affine too (its image normal direction does not change with f).
// Core residuals supply both ends; distance to their intervals is a lower
// bound on every grid focal's capped cost. Arcs contribute zero to the bound.
fn focal_bound(local: &Local<'_>, cam: &mut CameraModel, obs: &[&Observation], cutoff: f64) -> f64 {
    let mut bound = 0.0;
    let straight_is_affine = local.height == 0.0
        && local.surface.is_none()
        && cam.pose.distortion == RadialDistortion::NONE;
    for o in obs.iter().filter(|o| {
        matches!(o.target, super::super::Target::Point(_))
            || (straight_is_affine
                && matches!(
                    o.target,
                    super::super::Target::Curve(super::super::CentreCurve::Segment { .. })
                ))
    }) {
        cam.pose.ptz.focal_px = 500.0;
        let lo = local.residual(cam, o);
        cam.pose.ptz.focal_px = 60000.0;
        let hi = local.residual(cam, o);
        bound += match (lo, hi) {
            (Some((a, n)), Some((b, _))) => (0..n)
                .map(|i| {
                    let d = if a[i].min(b[i]) <= 0.0 && a[i].max(b[i]) >= 0.0 {
                        0.0
                    } else {
                        a[i].abs().min(b[i].abs())
                    };
                    (d * d).min(2500.0)
                })
                .sum::<f64>(),
            // With fixed distortion, visibility/radius do not depend on f.
            (None, None) if matches!(o.target, super::super::Target::Point(_)) => 5000.0,
            _ => 0.0,
        };
        if bound >= cutoff {
            break;
        }
    }
    bound
}

// Farthest-pixel sampling makes the search score span the picture rather than
// taking the first sixteen annotations of one stripe. No scene truth is used.
fn spread<'a>(all: &[&'a Observation], limit: usize) -> Vec<&'a Observation> {
    if all.len() <= limit {
        return all.to_vec();
    }
    let point_count = all
        .iter()
        .filter(|o| matches!(o.target, super::super::Target::Point(_)))
        .count()
        .min(4);
    let mut selected = vec![0];
    while selected.len() < limit {
        let need_point = selected
            .iter()
            .filter(|&&i| matches!(all[i].target, super::super::Target::Point(_)))
            .count()
            < point_count;
        let next = (0..all.len())
            .filter(|i| {
                !selected.contains(i)
                    && (!need_point || matches!(all[*i].target, super::super::Target::Point(_)))
            })
            .max_by(|&a, &b| {
                let distance = |i: usize| {
                    selected
                        .iter()
                        .map(|&k| all[i].px.distance(all[k].px))
                        .fold(f64::INFINITY, f64::min)
                };
                distance(a).total_cmp(&distance(b))
            });
        if let Some(i) = next {
            selected.push(i);
        } else {
            break;
        }
    }
    selected.into_iter().map(|i| all[i]).collect()
}

pub(super) fn initialise(
    input: &CalInput,
    all: Vec<&Observation>,
    mount: Option<&crate::camera::CameraMount>,
    approx: Option<crate::camera::Ptz>,
) -> Option<([f64; 3], f64)> {
    let mut local = initial_local(input, all, mount);
    if let Some(p) = approx
        && let Ok(fit) = lm::solve(
            &local,
            vec![p.pan_rad, p.tilt_rad, p.focal_px.ln()],
            &[1e-7; 3],
        )
    {
        local.cap = false;
        let r = local.residuals(&fit.x, None, &[]);
        let rms = (r.iter().map(|r| r * r).sum::<f64>() / r.len() as f64).sqrt();
        if rms <= 20.0 {
            return Some(([fit.x[0], fit.x[1], fit.x[2]], rms));
        }
        local.cap = true;
    }
    search(local)
}

fn initial_local<'a>(
    input: &CalInput,
    all: Vec<&'a Observation>,
    mount: Option<&crate::camera::CameraMount>,
) -> Local<'a> {
    Local {
        cam: camera(
            mount.cloned().unwrap_or_else(|| initial_mount(input)),
            input.raster,
            ImagePoint::new(
                f64::from(input.raster.width) / 2.0,
                f64::from(input.raster.height) / 2.0,
            ),
            ptz(&[0.0, 0.0, 500.0_f64.ln()]),
            RadialDistortion::NONE,
        ),
        observations: all,
        height: 0.0,
        half_width: input.crown_half_width_m,
        cap: true,
        profile: None,
        surface: None,
    }
}

/// Refit focal with an actual shared sweep head, then score every scalar row.
/// A frame is not admitted on the RMS of a different, independently fitted
/// head. Try the complete focal grid, so an ambiguous frame need not supply
/// its own reliable pan/tilt or even a successful independent search.
pub(super) fn with_head(
    input: &CalInput,
    observations: Vec<&Observation>,
    head: [f64; 2],
    mount: Option<&crate::camera::CameraMount>,
) -> Option<([f64; 3], f64)> {
    let mut local = initial_local(input, observations, mount);
    let seed = (0..=32)
        .map(|i| {
            let x = [
                head[0],
                head[1],
                (500.0_f64.ln() + f64::from(i) * 0.15).min(60000.0_f64.ln()),
            ];
            let r = local.residuals(&x, None, &[]);
            (r.iter().map(|r| r * r).sum::<f64>(), x)
        })
        .min_by(|a, b| a.0.total_cmp(&b.0))?
        .1;
    let fit = lm::solve(&local, seed.to_vec(), &[0.0, 0.0, 1e-7]).ok()?;
    local.cap = false;
    let r = local.residuals(&fit.x, None, &[]);
    let rms = (r.iter().map(|r| r * r).sum::<f64>() / r.len() as f64).sqrt();
    Some(([fit.x[0], fit.x[1], fit.x[2]], rms))
}

pub(super) fn search(local: Local<'_>) -> Option<([f64; 3], f64)> {
    // Eight well-spread annotations normally suffice for the coarse search;
    // retry with the full sixteen if that subset cannot explain the frame.
    search_samples(local.clone(), 8)
        .filter(|(_, rms)| *rms <= 20.0)
        .or_else(|| search_samples(local, 16))
}

fn search_samples(mut local: Local<'_>, limit: usize) -> Option<([f64; 3], f64)> {
    let all = std::mem::take(&mut local.observations);
    let mut obs = spread(&all, limit);
    // The sum is order-independent. Score cheap two-row crossings before
    // curve rays so the robust lower bound can reject a candidate sooner.
    obs.sort_by_key(|o| !matches!(o.target, super::super::Target::Point(_)));
    let mut cam = local.cam.clone();
    let mut best: Vec<(f64, [f64; 3])> = Vec::new();
    // Visit the same complete grid, starting near an annotated surface point.
    // This only improves the incumbent/cutoff early; it removes no candidates.
    let aim = all.iter().find_map(|o| {
        if let super::super::Target::Point(xy) = o.target {
            Some(xy)
        } else {
            None
        }
    });
    let (pan_first, tilt_first) = aim.map_or((0.0, 0.0), |xy| {
        let c = local.cam.mount.rotation_centre;
        let dx = xy[0] - c.x;
        let dy = xy[1] - c.y;
        (dx.atan2(dy), c.z.atan2(dx.hypot(dy)))
    });
    let mut pans: Vec<_> = (0..90).map(|i| -PI + f64::from(i) * TAU / 90.0).collect();
    pans.sort_by(|a, b| {
        let distance = |p: f64| ((p - pan_first + PI).rem_euclid(TAU) - PI).abs();
        distance(*a).total_cmp(&distance(*b))
    });
    let mut tilts: Vec<_> = (0..=45)
        .map(|i| (-10.0 + f64::from(i) * 2.0).to_radians())
        .collect();
    tilts.sort_by(|a, b| (a - tilt_first).abs().total_cmp(&(b - tilt_first).abs()));
    for pan in pans {
        for &tilt in &tilts {
            if local.profile.is_none() && best.len() == 20 {
                cam.pose.ptz.pan_rad = pan;
                cam.pose.ptz.tilt_rad = tilt;
                if focal_bound(&local, &mut cam, &obs, best[19].0) >= best[19].0 {
                    continue;
                }
            }
            for focal in 0..=32 {
                let x = [
                    pan,
                    tilt,
                    (500.0_f64.ln() + f64::from(focal) * 0.15).min(60000.0_f64.ln()),
                ];
                if local.profile.is_some() {
                    cam = local.at(&x);
                } else {
                    cam.pose.ptz = ptz(&x);
                }
                let cutoff = if best.len() < 20 {
                    f64::INFINITY
                } else {
                    best[19].0
                };
                let c = cost(&local, &cam, &obs, cutoff);
                if c >= cutoff {
                    continue;
                }
                let close = best.iter().position(|(_, q)| {
                    let dp = ((x[0] - q[0] + PI).rem_euclid(TAU) - PI).abs();
                    dp < 0.069 && (x[1] - q[1]).abs() < 0.034 && (x[2] - q[2]).abs() < 0.149
                });
                if let Some(i) = close {
                    if best[i].0 <= c {
                        continue;
                    }
                    best.remove(i);
                }
                best.push((c, x));
                best.sort_by(|a, b| a.0.total_cmp(&b.0));
                best.truncate(20);
            }
        }
    }
    local.cam = cam;
    local.observations = obs;
    local.cap = true;
    let scoring = Local {
        observations: all.clone(),
        ..local.clone()
    };
    let mut answer = None;
    for (_, seed) in best {
        let Ok(fit) = lm::solve(&local, seed.to_vec(), &[1e-7; 3]) else {
            continue;
        };
        // Ranking alone cannot repair a subset's line/arc ambiguity. Refine
        // every shortlisted basin on ALL available rows before choosing it.
        let Ok(fit) = lm::solve(&scoring, fit.x, &[1e-7; 3]) else {
            continue;
        };
        // A subset can have an exact but ambiguous fit (notably crossings
        // on one line). Rank its refined candidates against the whole frame.
        let c = scoring
            .residuals(&fit.x, None, &[])
            .iter()
            .map(|r| r * r)
            .sum::<f64>();
        if answer.as_ref().is_none_or(|(old, _)| c < *old) {
            answer = Some((c, [fit.x[0], fit.x[1], fit.x[2]]));
        }
    }
    let (_, x) = answer?;
    // Search is capped; the usability check is an uncapped RMS on every
    // available observation, including all frames pooled for a locked shot.
    let local = Local {
        observations: all,
        cap: false,
        ..local
    };
    let r = local.residuals(&x, None, &[]);
    let rms = (r.iter().map(|r| r * r).sum::<f64>() / r.len() as f64).sqrt();
    Some((x, rms))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::{CameraMount, MountAttitude};
    use crate::geometry::{FieldPoint, ImageSize};
    use crate::venue::Target;

    #[test]
    fn focal_interval_bound_never_prunes_a_better_grid_candidate() {
        let mut cam = camera(
            CameraMount {
                camera: crate::CameraId("bound".into()),
                rotation_centre: FieldPoint::new(1.0, -15.5, 7.0),
                attitude: MountAttitude::default(),
                nodal_offset_m: 0.0,
            },
            ImageSize::HD_1080,
            ImagePoint::new(960.0, 540.0),
            ptz(&[0.0, 0.4, 1800.0_f64.ln()]),
            RadialDistortion::NONE,
        );
        let mut observations: Vec<_> = [[-8.0, -1.83], [8.0, 1.83], [0.0, 7.62]]
            .into_iter()
            .enumerate()
            .map(|(i, xy)| Observation {
                px: ImagePoint::new(300.0 + i as f64 * 600.0, 450.0 + i as f64 * 80.0),
                target: Target::Point(xy),
                label: format!("p-{i}"),
            })
            .collect();
        for x in [-8.0, 0.0, 8.0] {
            observations.push(Observation {
                px: ImagePoint::new(1300.0, 600.0),
                target: Target::Curve(crate::venue::CentreCurve::Segment {
                    a: [x, -7.62],
                    b: [x, 7.62],
                }),
                label: "segment".into(),
            });
        }
        let local = Local {
            cam: cam.clone(),
            observations: observations.iter().collect(),
            height: 0.0,
            half_width: 7.62,
            cap: true,
            profile: None,
            surface: None,
        };
        for pan in 0..18 {
            for tilt in 0..10 {
                cam.pose.ptz.pan_rad = -PI + f64::from(pan) * TAU / 18.0;
                cam.pose.ptz.tilt_rad = (-10.0 + f64::from(tilt) * 10.0).to_radians();
                let lower = focal_bound(&local, &mut cam, &local.observations, f64::INFINITY);
                for focal in 0..=32 {
                    cam.pose.ptz.focal_px = (500.0_f64.ln() + f64::from(focal) * 0.15)
                        .min(60000.0_f64.ln())
                        .exp();
                    assert!(lower <= cost(&local, &cam, &local.observations, f64::INFINITY) + 1e-9);
                }
            }
        }
    }
}
