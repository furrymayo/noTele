//! Covariance and the final mount, optics and fixed-shot evidence.
use super::super::lm;
use super::super::*;
use super::init::Local;
use super::joint::Joint;
use super::{check_profile_corners, ptz};
use crate::camera::LensSample;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn covariance(joint: &Joint<'_>, fit: &lm::Fit) -> Result<(Vec<f64>, f64), CalError> {
    let inverse =
        lm::information_inverse(&fit.jacobian).ok_or_else(|| CalError::NoConvergence {
            detail: "joint information is singular; covariance is undefined".into(),
        })?;
    let p = inverse.len();
    let ssr: f64 = fit.residuals[..joint.observation_rows]
        .iter()
        .map(|v| v * v)
        .sum();
    let variance = ssr / (joint.observation_rows - p) as f64;
    let mut se = vec![0.0; fit.x.len()];
    let mut k = 0;
    for (i, step) in joint.steps.iter().enumerate() {
        if *step > 0.0 {
            se[i] = (variance * inverse[k][k]).sqrt();
            k += 1;
        }
    }
    if se.iter().any(|v| !v.is_finite()) {
        return Err(CalError::NoConvergence {
            detail: "non-finite joint covariance".into(),
        });
    }
    Ok((se, variance))
}

pub(super) fn profiles(
    joint: &Joint<'_>,
    fit: &lm::Fit,
    se: &[f64],
) -> Result<Vec<LensFit>, CalError> {
    let x = &fit.x;
    let mut lenses = Vec::new();
    for lens in &joint.lenses {
        let mut steps = Vec::new();
        for &i in &lens.sweeps {
            let f = &joint.frames[i];
            let Some(k) = f.k else {
                continue;
            };
            let n = f.end - f.start;
            steps.push(StepFit {
                frame: joint.input.frames[f.source].id.clone(),
                focal_px: x[f.focal].exp(),
                distortion: joint.distortion(x, f),
                se_k: [se[k], se[k + 1]],
                residual_px_rms: rms(&fit.residuals[f.start..f.end]),
                residuals: n,
            });
        }
        steps.sort_by(|a, b| a.focal_px.total_cmp(&b.focal_px));
        let Some(first) = steps.first() else {
            return Err(CalError::NoZoomRange {
                lens: lens.name.clone(),
                detail: "no initialised sweep".into(),
            });
        };
        let fmin = first.focal_px;
        let fmax = steps.last().map_or(fmin, |s| s.focal_px);
        if steps.len() < joint.input.settings.min_sweep_steps
            || fmax / fmin < joint.input.settings.min_zoom_ratio
        {
            return Err(CalError::NoZoomRange {
                lens: lens.name.clone(),
                detail: format!(
                    "{} sweep frames spanning ratio {}",
                    steps.len(),
                    fmax / fmin
                ),
            });
        }
        let mut samples = Vec::new();
        let mut begin = 0;
        while begin < steps.len() {
            let mut end = begin + 1;
            while end < steps.len()
                && steps[end].focal_px / steps[end - 1].focal_px
                    < joint.input.settings.focal_end_ratio
            {
                end += 1;
            }
            let group = &steps[begin..end];
            let mean = |axis: usize| {
                let mut numerator = 0.0;
                let mut denominator = 0.0;
                for s in group {
                    let w = 1.0 / s.se_k[axis].powi(2).max(1e-24);
                    numerator += w * if axis == 0 {
                        s.distortion.k1
                    } else {
                        s.distortion.k2
                    };
                    denominator += w;
                }
                numerator / denominator
            };
            samples.push(LensSample {
                focal_px: (group.iter().map(|s| s.focal_px.ln()).sum::<f64>() / group.len() as f64)
                    .exp(),
                distortion: RadialDistortion {
                    k1: mean(0),
                    k2: mean(1),
                },
            });
            begin = end;
        }
        // A radius must be safe for both the merged profile and the
        // independently reported step estimates (which file consumers can
        // validate too). Merging k need not preserve its conditioned radius.
        let max_valid_radius = samples
            .iter()
            .map(|s| s.distortion.conditioned_radius())
            .chain(steps.iter().map(|s| s.distortion.conditioned_radius()))
            .fold(2.0, f64::min);
        let profile = LensProfile {
            raster: joint.input.raster,
            principal_point: crate::geometry::ImagePoint::new(x[lens.pp], x[lens.pp + 1]),
            samples,
            focal_range_px: (
                fmin / joint.input.settings.focal_end_ratio,
                fmax * joint.input.settings.focal_end_ratio,
            ),
            max_valid_radius,
        };
        check_profile_corners(&profile).map_err(|error| CalError::BadProfile {
            lens: lens.name.clone(),
            error,
        })?;
        lenses.push(LensFit {
            lens: lens.name.clone(),
            profile,
            principal_point_se_px: [se[lens.pp], se[lens.pp + 1]],
            steps,
        });
    }
    Ok(lenses)
}

pub(super) fn fixed(
    joint: &Joint<'_>,
    fit: &lm::Fit,
    lenses: &[LensFit],
    variance: f64,
) -> Result<Vec<FixedPoseFit>, CalError> {
    let mut shots: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, f) in joint.frames.iter().enumerate() {
        if let FrameRole::Locked { shot } = &joint.input.frames[f.source].role {
            shots.entry(shot.clone()).or_default().push(i);
        }
    }
    // FixedPoseFit carries the marginal stage-A block, not the conditional
    // stage-B inverse: nuisance calibration uncertainty is part of this fit.
    let inverse =
        lm::information_inverse(&fit.jacobian).ok_or_else(|| CalError::NoConvergence {
            detail: "joint information is singular; fixed-pose covariance is undefined".into(),
        })?;
    let column = |parameter: usize| {
        joint.steps[..parameter]
            .iter()
            .filter(|s| **s > 0.0)
            .count()
    };
    let mut answer = Vec::new();
    for (shot, sources) in shots {
        let frame = &joint.frames[sources[0]];
        let lens = &lenses[frame.lens];
        let f = fit.x[frame.block + 2].exp();
        if lens.profile.distortion_at(f).is_none() {
            return Err(CalError::FocalOutsideProfile {
                shot: format!("locked shot {shot}"),
                focal_px: f,
            });
        }
        let observations: Vec<_> = sources
            .iter()
            .flat_map(|&i| {
                let f = &joint.frames[i];
                f.active
                    .iter()
                    .map(|&(o, _)| &joint.input.frames[f.source].obs[o])
            })
            .collect();
        let inliers = observations.len();
        let markings_matched = observations
            .iter()
            .map(|o| &o.label)
            .collect::<BTreeSet<_>>()
            .len();
        let local = Local {
            cam: joint.camera(&fit.x, sources[0]),
            observations,
            height: fit.x[6],
            half_width: joint.input.crown_half_width_m,
            cap: false,
            profile: Some(&lens.profile),
            surface: None,
        };
        let solved = lm::solve(
            &local,
            fit.x[frame.block..frame.block + 3].to_vec(),
            &[1e-7; 3],
        )
        .map_err(|detail| CalError::NoConvergence {
            detail: format!("fixed shot {shot}: {detail}"),
        })?;
        let ptz = ptz(&solved.x);
        let distortion = lens.profile.distortion_at(ptz.focal_px).ok_or_else(|| {
            CalError::FocalOutsideProfile {
                shot: format!("locked shot {shot}"),
                focal_px: ptz.focal_px,
            }
        })?;
        let covariance = PoseCovariance {
            m: std::array::from_fn(|i| {
                std::array::from_fn(|k| {
                    variance * inverse[column(frame.block + i)][column(frame.block + k)]
                })
            }),
        };
        answer.push(FixedPoseFit {
            shot,
            lens: lens.lens.clone(),
            ptz,
            distortion,
            covariance,
            quality: SolveQuality {
                markings_matched: markings_matched as u32,
                inliers: inliers as u32,
                residual_px_rms: rms(&solved.residuals),
                iterations: solved.iterations,
            },
            frames: sources
                .iter()
                .map(|&i| joint.input.frames[joint.frames[i].source].id.clone())
                .collect(),
        });
    }
    Ok(answer)
}

pub(super) fn frame_reports(
    joint: &Joint<'_>,
    fit: &lm::Fit,
    lenses: &[LensFit],
    fixed: &[FixedPoseFit],
    skipped: &mut Vec<SkippedFrame>,
) -> Vec<FrameFit> {
    let mut answer = Vec::new();
    for f in &joint.frames {
        let source = &joint.input.frames[f.source];
        let mut ptz = joint.ptz(&fit.x, f);
        let mut distortion = joint.distortion(&fit.x, f);
        if source.role == FrameRole::Moving {
            if let Some(k) = lenses[f.lens].profile.distortion_at(ptz.focal_px) {
                distortion = k;
            } else {
                skipped.push(SkippedFrame {
                    frame: source.id.clone(),
                    reason: "focal length outside written profile range".into(),
                });
                continue;
            }
        }
        if let FrameRole::Locked { shot } = &source.role
            && let Some(shot) = fixed.iter().find(|p| p.shot == *shot)
        {
            ptz = shot.ptz;
            distortion = shot.distortion;
        }
        // Reports use the actual returned camera, including the merged lens
        // table and stage-B fixed poses, not the old joint residual buffer.
        let mut cam = joint.camera(
            &fit.x,
            joint
                .frames
                .iter()
                .position(|q| std::ptr::eq(q, f))
                .unwrap_or(0),
        );
        cam.pose = crate::camera::CameraPose { ptz, distortion };
        let mut residuals = Vec::new();
        for &(o, _) in &f.active {
            if let Some((r, n)) = super::observation::residual(
                &cam,
                &source.obs[o],
                fit.x[6],
                joint.input.crown_half_width_m,
            ) {
                residuals.extend_from_slice(&r[..n]);
            }
        }
        answer.push(FrameFit {
            id: source.id.clone(),
            role: source.role.clone(),
            lens: source.lens.clone(),
            ptz,
            distortion,
            residual_px_rms: rms(&residuals),
            residuals: residuals.len(),
            dropped: f.kept.iter().filter(|v| !**v).count(),
        });
    }
    answer
}

pub(super) fn rms(r: &[f64]) -> f64 {
    if r.is_empty() {
        return 0.0;
    }
    (r.iter().map(|r| r * r).sum::<f64>() / r.len() as f64).sqrt()
}
