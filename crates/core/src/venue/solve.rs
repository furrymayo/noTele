//! Offline venue calibration: truth-free initialisation, joint fit, rejection,
//! crown decision, lens validation and conditional fixed-shot fits (M2-03).

mod init;
mod joint;
mod observation;
mod report;

use super::lm;
use super::*;
use crate::camera::{CameraModel, CameraPose, MountAttitude, Projection};
use crate::field::CrownProfile;
use crate::geometry::{ImagePoint, ImageSize};
use std::collections::{BTreeMap, BTreeSet};

fn ptz(x: &[f64]) -> Ptz {
    Ptz {
        pan_rad: x[0],
        tilt_rad: x[1],
        focal_px: x[2].exp(),
    }
}

fn initial_mount(input: &CalInput) -> CameraMount {
    CameraMount {
        camera: input.camera.clone(),
        rotation_centre: input.approx_centre,
        attitude: MountAttitude::default(),
        nodal_offset_m: 0.0,
    }
}

fn camera(
    mount: CameraMount,
    raster: ImageSize,
    principal_point: ImagePoint,
    ptz: Ptz,
    distortion: RadialDistortion,
) -> CameraModel {
    CameraModel {
        mount,
        raster,
        principal_point,
        max_valid_radius: distortion.conditioned_radius().min(2.0),
        pose: CameraPose { ptz, distortion },
    }
}

/// Validate every corner at 64 log-spaced focal lengths, including both ends.
/// A malformed profile is a Check fault; an interpolated inverse/round-trip
/// failure is a located Corner fault. This also applies to profiles read back.
pub fn check_profile_corners(profile: &LensProfile) -> Result<(), ProfileFault> {
    profile.check().map_err(ProfileFault::Check)?;
    let mount = CameraMount {
        camera: crate::CameraId("profile-check".into()),
        rotation_centre: FieldPoint::default(),
        attitude: MountAttitude::default(),
        nodal_offset_m: 0.0,
    };
    let (lo, hi) = profile.focal_range_px;
    for i in 0..64 {
        let f = if i == 0 {
            lo
        } else if i == 63 {
            hi
        } else {
            (lo.ln() + f64::from(i) / 63.0 * (hi.ln() - lo.ln())).exp()
        };
        let cam = CameraModel::from_profile(
            mount.clone(),
            profile,
            Ptz {
                pan_rad: 0.0,
                tilt_rad: 0.0,
                focal_px: f,
            },
        )
        .ok_or(ProfileFault::Corner {
            focal_px: f,
            corner: 0,
        })?;
        for (corner, px) in profile.raster.corners().into_iter().enumerate() {
            let valid = cam
                .undistort(px)
                .and_then(|p| cam.normalised_to_image(p))
                .is_some_and(|q| q.distance(px) <= 1e-6);
            if !valid {
                return Err(ProfileFault::Corner {
                    focal_px: f,
                    corner,
                });
            }
        }
    }
    Ok(())
}

fn validate(input: &CalInput) -> Result<(), CalError> {
    let bad = |detail: &str| CalError::BadInput {
        detail: detail.into(),
    };
    let s = input.settings;
    if input.raster.width == 0 || input.raster.height == 0 || input.camera.0.is_empty() {
        return Err(bad("empty camera id or raster"));
    }
    if !input.approx_centre.to_array().iter().all(|v| v.is_finite())
        || !input.crown_half_width_m.is_finite()
        || input.crown_half_width_m <= 0.0
    {
        return Err(bad(
            "approximate centre must be finite and crown half width must be positive",
        ));
    }
    if [
        s.min_zoom_ratio,
        s.extent_tolerance_m,
        s.outlier_sigmas,
        s.crown_significance,
        s.crown_min_height_m,
    ]
    .iter()
    .any(|v| !v.is_finite())
        || s.min_sweep_steps == 0
        || s.min_residuals_per_frame == 0
        || s.min_zoom_ratio <= 1.0
        || s.extent_tolerance_m < 0.0
        || s.outlier_sigmas <= 0.0
        || s.crown_significance <= 0.0
        || s.crown_min_height_m < 0.0
    {
        return Err(bad("invalid calibration limits or tolerances"));
    }
    let mut ids = BTreeSet::new();
    let mut shots = BTreeMap::new();
    for frame in &input.frames {
        if frame.id.is_empty() || frame.lens.is_empty() || !ids.insert(&frame.id) {
            return Err(bad("empty or duplicate frame id, or empty lens id"));
        }
        if let FrameRole::Locked { shot } = &frame.role {
            if shot.is_empty() {
                return Err(bad("empty locked shot id"));
            }
            if let Some(previous) = shots.insert(shot, &frame.lens)
                && previous != &frame.lens
            {
                return Err(bad("a locked shot uses two lenses"));
            }
        }
        for obs in &frame.obs {
            let finite = |v: &[f64]| v.iter().all(|v| v.is_finite());
            let target_ok = match obs.target {
                Target::Point(xy) => finite(&xy),
                Target::Curve(CentreCurve::Segment { a, b }) => {
                    finite(&a) && finite(&b) && (b[0] - a[0]).hypot(b[1] - a[1]) > 1e-9
                }
                Target::Curve(CentreCurve::Arc {
                    centre,
                    radius_m,
                    start_rad,
                    sweep_rad,
                }) => {
                    finite(&centre)
                        && finite(&[radius_m, start_rad, sweep_rad])
                        && radius_m > 0.0
                        && sweep_rad.abs() > 0.0
                        && sweep_rad.abs() <= std::f64::consts::TAU
                }
            };
            if !finite(&[obs.px.u, obs.px.v]) || !target_ok || obs.label.is_empty() {
                return Err(bad(&format!(
                    "frame {}: non-finite pixel, invalid target or empty label",
                    frame.id
                )));
            }
        }
    }
    Ok(())
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    let n = values.len();
    if n == 0 {
        return 0.0;
    }
    if n.is_multiple_of(2) {
        0.5 * (values[n / 2 - 1] + values[n / 2])
    } else {
        values[n / 2]
    }
}

fn reject(joint: &mut joint::Joint<'_>, fit: &lm::Fit, dropped: &mut Vec<Dropped>) -> usize {
    let r = &fit.residuals[..joint.observation_rows];
    let centre = median(r.to_vec());
    let sigma = 1.4826 * median(r.iter().map(|v| (v - centre).abs()).collect());
    let start = dropped.len();
    for i in 0..joint.frames.len() {
        let cam = joint.camera(&fit.x, i);
        let f = &mut joint.frames[i];
        for &(o, row) in &f.active {
            let obs = &joint.input.frames[f.source].obs[o];
            let outside = if let Target::Curve(c) = obs.target {
                observation::intersect(&cam, obs.px, fit.x[6], joint.input.crown_half_width_m)
                    .map(|p| observation::extent(c, p))
            } else {
                None
            };
            let largest = fit.residuals[row..row + observation::rows(obs)]
                .iter()
                .map(|r| r.abs())
                .fold(0.0, f64::max);
            let reason = if let Some(by_m) =
                outside.filter(|v| *v > joint.input.settings.extent_tolerance_m)
            {
                Some(DropReason::OutsideExtent { by_m })
            } else if largest > joint.input.settings.outlier_sigmas * sigma.max(1e-9) {
                Some(DropReason::Outlier {
                    sigmas: largest / sigma.max(1e-9),
                })
            } else {
                None
            };
            if let Some(reason) = reason {
                f.kept[o] = false;
                dropped.push(Dropped {
                    frame: joint.input.frames[f.source].id.clone(),
                    label: obs.label.clone(),
                    reason,
                });
            }
        }
    }
    dropped.len() - start
}

#[cfg(test)]
pub(super) fn fit_known_model(
    cam: CameraModel,
    observations: &[Observation],
    half_width: f64,
) -> Result<(Ptz, PoseCovariance), String> {
    let p = cam.pose.ptz;
    let local = init::Local {
        cam,
        observations: observations.iter().collect(),
        height: 0.0,
        half_width,
        cap: false,
        profile: None,
    };
    let fit = lm::solve(
        &local,
        vec![p.pan_rad, p.tilt_rad, p.focal_px.ln()],
        &[1e-7; 3],
    )?;
    let inv = lm::information_inverse(&fit.jacobian).ok_or("singular known-model information")?;
    let ssr = fit.residuals.iter().map(|r| r * r).sum::<f64>();
    let variance = ssr / (fit.residuals.len() - 3) as f64;
    Ok((
        ptz(&fit.x),
        PoseCovariance {
            m: std::array::from_fn(|i| std::array::from_fn(|k| variance * inv[i][k])),
        },
    ))
}

/// Recover one mount, one profile per lens configuration, a tested surface,
/// and a fixed pose for every usable locked shot. No initial truth is accepted.
pub fn calibrate(input: &CalInput) -> Result<Calibration, CalError> {
    validate(input)?;
    let mut skipped = Vec::new();
    let (mut joint, mut x) = joint::Joint::build(input, &mut skipped)?;
    let mut dropped = Vec::new();
    let mut iterations = 0;
    let mut final_fit = None;
    for round in 0..4 {
        joint.rebuild(&x)?;
        let fit = lm::solve(&joint, x, &joint.steps).map_err(|detail| CalError::NoConvergence {
            detail: format!("joint round {}: {detail}", round + 1),
        })?;
        iterations += fit.iterations;
        // There must be a solve after the final rejection; never return
        // statistics or covariance for data we say was left out.
        if round == 3 {
            final_fit = Some(fit);
            break;
        }
        let count = reject(&mut joint, &fit, &mut dropped);
        if count == 0 {
            final_fit = Some(fit);
            break;
        }
        x = fit.x;
    }
    let mut fit = final_fit.ok_or_else(|| CalError::NoConvergence {
        detail: "outer rounds produced no fit".into(),
    })?;
    let (free_se, _) = report::covariance(&joint, &fit)?;
    let height_m = fit.x[6];
    let se_m = free_se[6];
    let adopted = height_m > input.settings.crown_significance * se_m
        && height_m > input.settings.crown_min_height_m;
    let surface = if adopted {
        SurfaceModel::Crown(CrownProfile {
            crown_height_m: height_m,
            half_width_m: input.crown_half_width_m,
        })
    } else {
        SurfaceModel::Flat
    };
    if !adopted {
        fit.x[6] = 0.0;
        joint.steps[6] = 0.0;
        joint.rebuild(&fit.x)?;
        fit = lm::solve(&joint, fit.x, &joint.steps).map_err(|detail| CalError::NoConvergence {
            detail: format!("flat refit: {detail}"),
        })?;
        iterations += fit.iterations;
    }
    let (se, variance) = report::covariance(&joint, &fit)?;
    let lenses = report::profiles(&joint, &fit, &se)?;
    let fixed_poses = report::fixed(&joint, &fit, &lenses, variance)?;
    let frames = report::frame_reports(&joint, &fit, &lenses, &fixed_poses, &mut skipped);
    let mut notes = Vec::new();
    if se[5] > 0.05 {
        notes
            .push("nodal offset not separable from the rotation centre with this pan range".into());
    }
    for lens in &lenses {
        if lens.principal_point_se_px.iter().any(|s| *s > 0.5) {
            notes.push(format!(
                "lens {} principal point standard error exceeds 0.5 px",
                lens.lens
            ));
        }
    }
    if se_m > 0.01 {
        notes.push("crown standard error exceeds 0.01 m".into());
    }
    Ok(Calibration {
        mount: MountFit {
            mount: joint.mount(&fit.x),
            se: std::array::from_fn(|i| se[i]),
        },
        lenses,
        crown: CrownFit {
            height_m,
            se_m,
            adopted,
            surface,
        },
        fixed_poses,
        frames,
        skipped,
        dropped,
        residual_px_rms: report::rms(&fit.residuals[..joint.observation_rows]),
        iterations,
        notes,
    })
}
