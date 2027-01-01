//! Offline venue calibration: truth-free initialisation, joint fit, rejection,
//! crown decision, lens validation and joint-covariance fixed-shot fits (M2-03).

mod floor;
mod init;
mod joint;
mod observation;
mod report;
mod uncertainty;

use super::lm;
use super::*;
use crate::camera::{CameraModel, CameraPose, MountAttitude, Projection};
use crate::field::CrownProfile;
use crate::geometry::{ImagePoint, ImageSize};
use std::collections::{BTreeMap, BTreeSet};

/// D-049's moment estimator, for the reference solve (card MB-04).
pub(in crate::venue) fn moments_components(
    r: &[f64],
    clusters: &[Vec<usize>],
    j: &[Vec<f64>],
    inverse: &[Vec<f64>],
    floor_px: f64,
) -> Result<ErrorModel, CalError> {
    uncertainty::moment_components(r, clusters, j, inverse, floor_px)
}

/// The court solver's residual of one observation on the flat ground (no
/// crown), for the reference solve's ground targets (card MB-04): the same
/// arithmetic, one function.
pub(in crate::venue) fn observation_residual(
    cam: &CameraModel,
    obs: &Observation,
) -> Option<([f64; 2], usize)> {
    observation::residual(cam, obs, 0.0, 1.0)
}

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
        s.focal_end_ratio,
        s.bias_floor_px,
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
        || s.focal_end_ratio <= 1.0
        || s.focal_end_ratio > 1.05
        || s.bias_floor_px < 0.0
        || s.extent_tolerance_m < 0.0
        || s.outlier_sigmas <= 0.0
        || s.crown_significance <= 0.0
        || s.crown_min_height_m < 0.0
    {
        return Err(bad("invalid calibration limits or tolerances"));
    }
    let mut ids = BTreeSet::new();
    let mut shots = BTreeMap::new();
    let mut sweeps = BTreeMap::new();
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
        if let FrameRole::Sweep { sweep } = &frame.role {
            if sweep.is_empty() {
                return Err(bad("empty sweep id"));
            }
            if let Some(previous) = sweeps.insert(sweep, &frame.lens)
                && previous != &frame.lens
            {
                return Err(bad("a sweep uses two lenses"));
            }
        }
        if input.is_fixed_focal(&frame.lens) && matches!(frame.role, FrameRole::Sweep { .. }) {
            return Err(bad(&format!(
                "frame {}: lens {} is fixed-focal and takes no sweep",
                frame.id, frame.lens
            )));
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
    for lens in &input.fixed_focal {
        let n = shots
            .values()
            .filter(|l| l.as_str() == lens.as_str())
            .count();
        if n > 1 {
            return Err(bad(&format!(
                "fixed-focal lens {lens} carries {n} locked shots (one per fixed-focal lens)"
            )));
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
        surface: None,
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

/// Evaluate every held-out observation with exactly the solver's residual
/// definition (two scalar rows per point, one signed normal row per curve).
/// No fitting or rejection is performed: an unevaluable observation is an
/// error rather than silently improving the held-out score.
pub fn frame_residuals(
    cam: &CameraModel,
    surface: &SurfaceModel,
    obs: &[Observation],
) -> Result<Vec<f64>, CalError> {
    if obs.is_empty() {
        return Err(CalError::TooFewObservations {
            detail: "held-out frame has no observations".into(),
        });
    }
    let mut rows = Vec::new();
    for o in obs {
        let (values, count) =
            observation::residual_on_surface(cam, o, surface).ok_or_else(|| {
                CalError::BadInput {
                    detail: format!("held-out observation {} cannot be projected", o.label),
                }
            })?;
        rows.extend_from_slice(&values[..count]);
    }
    Ok(rows)
}

/// Floor distance in metres between where `obs`'s pixel ray meets the surface
/// and the marking position the camera model assigns it: for a crossing, the
/// distance to the crossing point; for a trace, the signed distance to the
/// marking's centre curve (positive left of the curve's direction). A court
/// residual expressed on the floor (no truth needed), for held-out reports.
pub fn field_error_m(cam: &CameraModel, surface: &SurfaceModel, obs: &Observation) -> Option<f64> {
    use crate::field::Surface;
    let hit = surface.intersect(&cam.pixel_ray(obs.px)?)?;
    match obs.target {
        Target::Point(xy) => Some((hit.x - xy[0]).hypot(hit.y - xy[1])),
        Target::Curve(c) => {
            let (foot, tangent) = observation::supporting(c, hit)?;
            // Positive on the left of the centre line's direction, so a
            // per-marking mean is meaningful (an RMS ignores the sign).
            let d = (hit.x - foot[0]) * -tangent[1] + (hit.y - foot[1]) * tangent[0];
            d.is_finite().then_some(d)
        }
    }
}

/// Hand-calibrate a frame with the mount, surface and lens held fixed.
/// Without an approximate pose, use the same robust coarse search as the
/// joint calibration. Only pan, tilt and log focal are fitted; distortion is
/// interpolated from the supplied profile, never extrapolated in the result.
pub fn solve_frame_pose(
    mount: &CameraMount,
    profile: &LensProfile,
    surface: &SurfaceModel,
    raster: ImageSize,
    obs: &[Observation],
    approx: Option<Ptz>,
) -> Result<(Ptz, RadialDistortion, f64, usize), CalError> {
    profile.check().map_err(|error| CalError::BadProfile {
        lens: "frame".into(),
        error: ProfileFault::Check(error),
    })?;
    surface.check().map_err(|error| CalError::BadInput {
        detail: format!("frame surface: {error}"),
    })?;
    if raster != profile.raster
        || ![
            mount.attitude.roll_rad,
            mount.attitude.pitch_rad,
            mount.nodal_offset_m,
        ]
        .iter()
        .all(|v| v.is_finite())
        || approx.is_some_and(|p| {
            ![p.pan_rad, p.tilt_rad, p.focal_px]
                .iter()
                .all(|v| v.is_finite())
                || p.focal_px <= 0.0
        })
    {
        return Err(CalError::BadInput {
            detail: "frame raster differs from profile, or mount/approximate pose is invalid"
                .into(),
        });
    }
    // Use the same identifier, marking and finite-value validation as calibrate.
    validate(&CalInput {
        camera: mount.camera.clone(),
        raster,
        approx_centre: mount.rotation_centre,
        crown_half_width_m: 1.0,
        frames: vec![CalFrame {
            id: "frame".into(),
            role: FrameRole::Moving,
            lens: "frame".into(),
            obs: obs.to_vec(),
        }],
        settings: CalSettings::DEFAULT,
        fixed_focal: Vec::new(),
    })?;
    let enough = |observations: &[&Observation]| {
        observations
            .iter()
            .map(|o| observation::rows(o))
            .sum::<usize>()
            >= CalSettings::DEFAULT.min_residuals_per_frame
            && observations
                .iter()
                .map(|o| &o.label)
                .collect::<BTreeSet<_>>()
                .len()
                >= 3
    };
    let mut local = init::Local {
        cam: camera(
            mount.clone(),
            raster,
            profile.principal_point,
            approx.unwrap_or(Ptz {
                pan_rad: 0.0,
                tilt_rad: 0.0,
                focal_px: profile.focal_range_px.0,
            }),
            RadialDistortion::NONE,
        ),
        observations: obs.iter().collect(),
        height: 0.0,
        half_width: 1.0,
        cap: false,
        profile: Some(profile),
        surface: Some(surface),
    };
    local.cam.max_valid_radius = profile.max_valid_radius;
    if !enough(&local.observations) {
        return Err(CalError::TooFewObservations {
            detail: "frame needs at least eight scalar residuals from three labels".into(),
        });
    }
    let seed = if let Some(p) = approx {
        [p.pan_rad, p.tilt_rad, p.focal_px.ln()]
    } else {
        init::search(local.clone())
            .filter(|(_, rms)| *rms <= 20.0)
            .ok_or_else(|| CalError::NoConvergence {
                detail: "frame: no pose found (best RMS exceeds 20 px)".into(),
            })?
            .0
    };
    let fit =
        lm::solve(&local, seed.to_vec(), &[1e-7; 3]).map_err(|detail| CalError::NoConvergence {
            detail: format!("frame pose: {detail}"),
        })?;
    let p = ptz(&fit.x);
    let distortion =
        profile
            .distortion_at(p.focal_px)
            .ok_or_else(|| CalError::FocalOutsideProfile {
                shot: "hand-fitted frame".into(),
                focal_px: p.focal_px,
            })?;
    local.cam.pose = CameraPose { ptz: p, distortion };
    local
        .observations
        .retain(|o| observation::residual_on_surface(&local.cam, o, surface).is_some());
    if !enough(&local.observations) {
        return Err(CalError::TooFewObservations {
            detail: "frame has too few evaluable residuals from three labels".into(),
        });
    }
    let fit = lm::solve(&local, fit.x, &[1e-7; 3]).map_err(|detail| CalError::NoConvergence {
        detail: format!("frame pose refit: {detail}"),
    })?;
    let p = ptz(&fit.x);
    let distortion =
        profile
            .distortion_at(p.focal_px)
            .ok_or_else(|| CalError::FocalOutsideProfile {
                shot: "hand-fitted frame".into(),
                focal_px: p.focal_px,
            })?;
    Ok((
        p,
        distortion,
        report::rms(&fit.residuals),
        fit.residuals.len(),
    ))
}

/// Recover one mount, one profile per lens configuration, a tested surface,
/// and a fixed pose for every usable locked shot. No initial truth is accepted.
pub fn calibrate(input: &CalInput) -> Result<Calibration, CalError> {
    validate(input)?;
    let mut skipped = Vec::new();
    let (mut joint, mut x) = joint::Joint::build(input, &mut skipped, None, None)?;
    let mut dropped = Vec::new();
    let mut iterations = 0;
    let mut final_fit = None;
    for round in 0..4 {
        joint.rebuild(&x)?;
        let mut fit =
            lm::solve(&joint, x, &joint.steps).map_err(|detail| CalError::NoConvergence {
                detail: format!("joint round {}: {detail}", round + 1),
            })?;
        iterations += fit.iterations;
        // A rough operator centre can make a correct line-only shot exceed
        // the 20 px admission limit even at its best three-parameter fit.
        // Retry search ONCE using the mount inferred from the admitted data,
        // before rejecting any observation. Keep the same coverage/RMS gates
        // and only replace the layout if all old frames survive and new ones
        // enter. This is a truth-free bootstrap, not a relaxed admission rule.
        if round == 0
            && skipped
                .iter()
                .any(|s| s.reason.starts_with("no pose found"))
        {
            let mount = joint.mount(&fit.x);
            let mut retry_skipped = Vec::new();
            // Already fitted frames need only a local refit at the bootstrap
            // mount; retain a full search fallback under the same RMS gate.
            let previous = joint
                .frames
                .iter()
                .map(|f| (f.source, joint.ptz(&fit.x, f)))
                .collect();
            if let Ok((retry, seed)) =
                joint::Joint::build(input, &mut retry_skipped, Some(&mount), Some(&previous))
                && retry.frames.len() > joint.frames.len()
                && joint
                    .frames
                    .iter()
                    .all(|old| retry.frames.iter().any(|f| f.source == old.source))
            {
                fit = lm::solve(&retry, seed, &retry.steps).map_err(|detail| {
                    CalError::NoConvergence {
                        detail: format!("mount-bootstrap joint fit: {detail}"),
                    }
                })?;
                iterations += fit.iterations;
                joint = retry;
                skipped = retry_skipped;
            }
        }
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
    let free_covariance = uncertainty::estimate(&joint, &fit)?;
    let height_m = fit.x[6];
    let se_m = free_covariance.se[6];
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
    let covariance = uncertainty::estimate(&joint, &fit)?;
    let se = &covariance.se;
    let lenses = report::profiles(&joint, &fit, se)?;
    let fixed_poses = report::fixed(&joint, &fit, &lenses, &covariance.matrix)?;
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
    for lens in &lenses {
        if input.is_fixed_focal(&lens.lens) {
            let (lo, hi) = lens.profile.focal_range_px;
            notes.push(format!(
                "lens {} is fixed-focal (D-052): one-sample profile, focal {lo:.1}..{hi:.1} px; the zoom must stay at this shot's position",
                lens.lens
            ));
        }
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
        error_model: covariance.model,
        iterations,
        notes,
    })
}
