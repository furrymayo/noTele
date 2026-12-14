//! Truth-free coarse search and local three-parameter refinement.
use super::super::lm::{self, Problem};
use super::super::{CalInput, Observation};
use super::observation::{residual, rows};
use super::{camera, initial_mount, ptz};
use crate::camera::{CameraModel, RadialDistortion};
use crate::geometry::ImagePoint;
use std::f64::consts::{PI, TAU};

pub(super) struct Local<'a> {
    pub cam: CameraModel,
    pub observations: Vec<&'a Observation>,
    pub height: f64,
    pub half_width: f64,
    pub cap: bool,
    pub profile: Option<&'a crate::camera::LensProfile>,
}

impl Problem for Local<'_> {
    fn residuals(&self, x: &[f64], _: Option<usize>, _: &[f64]) -> Vec<f64> {
        let mut cam = self.cam.clone();
        cam.pose.ptz = ptz(x);
        if let Some(profile) = self.profile {
            let f = cam
                .pose
                .ptz
                .focal_px
                .clamp(profile.focal_range_px.0, profile.focal_range_px.1);
            let Some(k) = profile.distortion_at(f) else {
                return vec![50.0; self.observations.iter().map(|o| rows(o)).sum()];
            };
            cam.pose.distortion = k;
        }
        let mut r = Vec::new();
        for o in &self.observations {
            let (v, n) =
                residual(&cam, o, self.height, self.half_width).unwrap_or(([50.0; 2], rows(o)));
            r.extend(
                v[..n]
                    .iter()
                    .map(|v| if self.cap { v.clamp(-50.0, 50.0) } else { *v }),
            );
        }
        r
    }
}

fn cost(cam: &CameraModel, obs: &[&Observation], width: f64, cutoff: f64) -> f64 {
    let mut cost = 0.0;
    for o in obs {
        let (v, n) = residual(cam, o, 0.0, width).unwrap_or(([50.0; 2], rows(o)));
        cost += v[..n].iter().map(|r| (r * r).min(2500.0)).sum::<f64>();
        if cost >= cutoff {
            break;
        }
    }
    cost
}

// Farthest-pixel sampling makes the search score span the picture rather than
// taking the first sixteen annotations of one stripe. No scene truth is used.
fn spread<'a>(all: &[&'a Observation]) -> Vec<&'a Observation> {
    if all.len() <= 16 {
        return all.to_vec();
    }
    let mut selected = vec![0];
    while selected.len() < 16 {
        let next = (0..all.len())
            .filter(|i| !selected.contains(i))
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

pub(super) fn initialise(input: &CalInput, all: Vec<&Observation>) -> Option<([f64; 3], f64)> {
    let obs = spread(&all);
    let mut cam = camera(
        initial_mount(input),
        input.raster,
        ImagePoint::new(
            f64::from(input.raster.width) / 2.0,
            f64::from(input.raster.height) / 2.0,
        ),
        ptz(&[0.0, 0.0, 500.0_f64.ln()]),
        RadialDistortion::NONE,
    );
    let mut best: Vec<(f64, [f64; 3])> = Vec::new();
    for pan in 0..90 {
        for tilt in 0..=45 {
            for focal in 0..=32 {
                let x = [
                    -PI + f64::from(pan) * TAU / 90.0,
                    (-10.0 + f64::from(tilt) * 2.0).to_radians(),
                    (500.0_f64.ln() + f64::from(focal) * 0.15).min(60000.0_f64.ln()),
                ];
                cam.pose.ptz = ptz(&x);
                let cutoff = if best.len() < 20 {
                    f64::INFINITY
                } else {
                    best[19].0
                };
                let c = cost(&cam, &obs, input.crown_half_width_m, cutoff);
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
    let local = Local {
        cam,
        observations: obs,
        height: 0.0,
        half_width: input.crown_half_width_m,
        cap: true,
        profile: None,
    };
    let mut answer = None;
    for (_, seed) in best {
        let Ok(fit) = lm::solve(&local, seed.to_vec(), &[1e-7; 3]) else {
            continue;
        };
        let c = fit.residuals.iter().map(|r| r * r).sum::<f64>();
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
