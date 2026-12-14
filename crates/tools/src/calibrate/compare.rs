//! Synthetic truth comparisons; never called by calibration.
use super::evidence::{self, EvidenceSet, SampleTally, verdict};
use super::{cli::Options, input};
use crate::annotate::format::Split;
use notele_core::camera::{CameraModel, CameraMount, LensProfile, Ptz, RadialDistortion};
use notele_core::field::SurfaceModel;
use notele_core::venue::file::PlanRole;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub fn radial_displacement(f: f64, a: RadialDistortion, b: RadialDistortion, radius: f64) -> f64 {
    // Difference of the shared Brown polynomials, not another projection.
    // |dk1*r^3 + dk2*r^5| attains its maximum at an endpoint or this stationary r.
    let (d1, d2) = (a.k1 - b.k1, a.k2 - b.k2);
    let at = |r: f64| f * (d1 * r.powi(3) + d2 * r.powi(5)).abs();
    let mut maximum = at(radius);
    let square = -3.0 * d1 / (5.0 * d2);
    if square.is_finite() && square > 0.0 && square < radius * radius {
        maximum = maximum.max(at(square.sqrt()));
    }
    maximum
}

pub fn profile_displacement(
    recovered: &LensProfile,
    truth: &LensProfile,
    mount: &CameraMount,
) -> Result<f64, String> {
    let (lo, hi) = recovered.focal_range_px;
    let mut worst: f64 = 0.0;
    for i in 0..64 {
        let f = match i {
            0 => lo,
            63 => hi,
            _ => (lo.ln() + f64::from(i) / 63.0 * (hi.ln() - lo.ln())).exp(),
        };
        // Estimated sweep endpoints can lie just beyond the generator's range.
        // Truth is explicitly endpoint-held there; recovered optics never extrapolate.
        let tf = f.clamp(truth.focal_range_px.0, truth.focal_range_px.1);
        let a = recovered
            .distortion_at(f)
            .ok_or("recovered focal outside profile")?;
        let b = truth
            .distortion_at(tf)
            .ok_or("truth focal outside profile")?;
        let mut true_cam = CameraModel::from_profile(
            mount.clone(),
            truth,
            Ptz {
                pan_rad: 0.0,
                tilt_rad: 0.0,
                focal_px: tf,
            },
        )
        .ok_or("invalid truth profile")?;
        true_cam.pose.ptz.focal_px = f;
        let rec_cam = CameraModel::from_profile(
            mount.clone(),
            recovered,
            Ptz {
                pan_rad: 0.0,
                tilt_rad: 0.0,
                focal_px: f,
            },
        )
        .ok_or("invalid recovered profile")?;
        use notele_core::camera::Projection;
        let mut radius: f64 = 0.0;
        for cam in [&true_cam, &rec_cam] {
            for corner in cam.raster.corners() {
                let p = cam
                    .undistort(corner)
                    .ok_or("corner cannot undistort during comparison")?;
                radius = radius.max(p.x.hypot(p.y));
            }
        }
        worst = worst.max(radial_displacement(f, a, b, radius));
    }
    Ok(worst)
}

pub fn mahalanobis(error: [f64; 3], covariance: [[f64; 3]; 3]) -> Result<f64, String> {
    let mut lower = [[0.0; 3]; 3];
    let mut whitened = [0.0; 3];
    for i in 0..3 {
        for j in 0..=i {
            let value = covariance[i][j] - (0..j).map(|k| lower[i][k] * lower[j][k]).sum::<f64>();
            if i == j {
                if !value.is_finite() || value <= 0.0 {
                    return Err("fixed covariance is not positive definite".into());
                }
                lower[i][j] = value.sqrt();
            } else {
                lower[i][j] = value / lower[j][j];
            }
        }
        whitened[i] =
            (error[i] - (0..i).map(|j| lower[i][j] * whitened[j]).sum::<f64>()) / lower[i][i];
    }
    Ok(whitened.iter().map(|v| v * v).sum())
}

fn true_profile(set: &EvidenceSet, path: &Path, n: u32) -> Result<LensProfile, String> {
    let value: serde_json::Value =
        serde_json::from_str(&input::text(&path.join("clip.json"))?).map_err(|e| e.to_string())?;
    let seed = value["seed"].as_u64().ok_or("clip.json: missing seed")?;
    let frames = value["frames"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .ok_or("clip.json: invalid frames")?;
    let options = crate::eval::options_from_clip(&value)?;
    let (mut spec, _) = crate::synth::prepare(&set.sport, seed, frames, &options);
    spec.optics = crate::synth::truth::optics_from_json(&value["optics"])
        .ok_or("clip.json: invalid optics")?;
    spec.extender = if value["shot"]["extender"].is_null() {
        None
    } else {
        let e = &value["shot"]["extender"];
        Some(crate::synth::shot::Extender {
            t_s: e["t_s"].as_f64().ok_or("clip.json: missing extender.t_s")?,
            factor: e["factor"]
                .as_f64()
                .ok_or("clip.json: missing extender.factor")?,
        })
    };
    Ok(spec.optics_at(crate::synth::shot::frame_time_s(n)))
}

fn bound(name: &str, recovered: f64, truth: f64, limit: f64, unit: &str) -> bool {
    let error = (recovered - truth).abs();
    let pass = error.is_finite() && error <= limit;
    println!(
        "{name}: recovered {recovered:.9} true {truth:.9}; abs error {error:.9} {unit} <= {limit}: {}",
        verdict(pass)
    );
    pass
}

/// Mean of per-shot means, maximum of individual held-out frames, and verdict.
/// An empty/non-finite set is not evidence of honest covariance.
fn covariance_honesty(shots: &[Vec<f64>]) -> (f64, f64, bool) {
    if shots.is_empty()
        || shots
            .iter()
            .any(|frames| frames.is_empty() || frames.iter().any(|v| !v.is_finite() || *v < 0.0))
    {
        return (f64::INFINITY, f64::INFINITY, false);
    }
    let mean = shots
        .iter()
        .map(|frames| frames.iter().sum::<f64>() / frames.len() as f64)
        .sum::<f64>()
        / shots.len() as f64;
    let max = shots.iter().flatten().copied().fold(0.0, f64::max);
    (mean, max, mean <= 6.0 && max <= 11.34)
}

pub fn run(o: &Options) -> Result<bool, String> {
    let set = EvidenceSet::open(o.venue.as_deref().ok_or("missing venue")?, &o.annotations)?;
    println!("Synthetic comparison bounds (not real-footage acceptance):");
    println!(
        "  rotation centre each axis <= 0.05 m, roll/pitch <= 0.5 mrad, nodal <= 0.05 m: 5 cm projection-centre error is about 2 in before pose re-solve; reprojection is binding."
    );
    println!("  principal point each axis <= 0.5 px per lens: constant over zoom (SPEC §4.6).");
    println!(
        "  distortion displacement <= 1.0 px: 64 log-spaced recovered focals, exact maximum of f*|s_rec-s_true|*r through both profiles' corner radii; truth endpoint-held beyond its range, extender via ShotSpec::optics_at."
    );
    println!("  crown decision Flat on flat truth (D-031 h); report h +/- se.");
    println!(
        "  fixed held-out true reprojection RMS <= 0.5 px, max <= 1.5 px per shot: far inside 2.5 px; every visible line/arc and default logo outline at 0.25 m (ACCEPTANCE §10.3). Field error is 2D inches."
    );
    println!(
        "  e^T C^-1 e <= 11.34 per held-out fixed frame (chi-squared 3 dof, 0.99 quantile); mean over shots <= 6.0 (honest mean 3; allows 2x variance misstatement)."
    );
    let mut pass = true;
    let mut checked_mount = false;
    let mut checked_lenses = BTreeSet::new();
    for source in &set.venue.calibration.sources {
        let split = Split::parse(&source.split).ok_or("invalid source split")?;
        let ann = set.annotation(source, split)?;
        let truth = set.truth(&ann)?.ok_or("compare needs synthetic truth")?;
        if truth.surface != SurfaceModel::Flat {
            return Err("synthetic proof compare requires flat court truth".into());
        }
        let n = *ann.frames.keys().next().ok_or("empty annotation file")?;
        let true_cam = truth.camera(n).ok_or("missing synthetic frame truth")?;
        let rec = set
            .venue
            .camera_mount(&set.venue.cameras[0].id)
            .ok_or("missing mount")?;
        let a = [
            rec.rotation_centre.x,
            rec.rotation_centre.y,
            rec.rotation_centre.z,
            rec.attitude.roll_rad * 1000.0,
            rec.attitude.pitch_rad * 1000.0,
            rec.nodal_offset_m,
        ];
        let b = [
            true_cam.mount.rotation_centre.x,
            true_cam.mount.rotation_centre.y,
            true_cam.mount.rotation_centre.z,
            true_cam.mount.attitude.roll_rad * 1000.0,
            true_cam.mount.attitude.pitch_rad * 1000.0,
            true_cam.mount.nodal_offset_m,
        ];
        // Check every source's mount; print one table, and any inconsistent source.
        for (i, name) in ["centre x", "centre y", "centre z", "roll", "pitch", "nodal"]
            .iter()
            .enumerate()
        {
            let limit = if i == 3 || i == 4 { 0.5 } else { 0.05 };
            if !checked_mount || (a[i] - b[i]).abs() > limit {
                pass &= bound(
                    name,
                    a[i],
                    b[i],
                    limit,
                    if i == 3 || i == 4 { "mrad" } else { "m" },
                );
            }
        }
        checked_mount = true;
        if checked_lenses.insert(source.lens.clone()) {
            let profile = set.profile(&source.lens)?;
            let truth_profile = true_profile(&set, &input::clip_path(&set.dir, &ann), n)?;
            pass &= bound(
                &format!("{} principal u", source.lens),
                profile.principal_point.u,
                truth_profile.principal_point.u,
                0.5,
                "px",
            );
            pass &= bound(
                &format!("{} principal v", source.lens),
                profile.principal_point.v,
                truth_profile.principal_point.v,
                0.5,
                "px",
            );
            let displacement = profile_displacement(&profile, &truth_profile, &true_cam.mount)?;
            pass &= bound(
                &format!("{} distortion max displacement", source.lens),
                displacement,
                0.0,
                1.0,
                "px",
            );
        }
    }
    if !checked_mount || checked_lenses.len() != set.lenses.len() {
        return Err("not every recovered mount/lens has synthetic truth".into());
    }
    let crown = &set.venue.crown_fit;
    let flat = !crown.adopted && set.venue.surface == SurfaceModel::Flat;
    pass &= flat;
    println!(
        "crown h {:.9} +/- {:.9} m; decision {:?}: {}",
        crown.height_m,
        crown.se_m,
        set.venue.surface,
        verdict(flat)
    );
    let samples = evidence::sample_xy(&set.idx, &crate::synth::logo_boxes(&set.sport));
    let mut groups: BTreeMap<String, (SampleTally, SampleTally)> = BTreeMap::new();
    let mut covariance_values: BTreeMap<String, Vec<f64>> = BTreeMap::new();
    for (source, ann) in set.held_out()? {
        if source.role != PlanRole::Locked {
            continue;
        }
        let truth = set.truth(&ann)?.ok_or("compare needs synthetic truth")?;
        let cam = set.fixed_camera(&source)?;
        let fixed = set.fixed(&source)?;
        for (&n, frame) in &ann.frames {
            let (px, inches) =
                evidence::true_errors(&cam, &set.venue.surface, &truth, n, &samples, frame)?;
            println!(
                "true {}#{n} {}: RMS {:.6} max {:.6} px; field RMS {:.6} max {:.6} in (2D), n {}",
                source.annotations,
                fixed.shot,
                px.rms(),
                px.max,
                inches.rms(),
                inches.max,
                px.n
            );
            let entry = groups.entry(fixed.shot.clone()).or_default();
            entry.0.merge(&px);
            entry.1.merge(&inches);
            let t = truth.camera(n).ok_or("missing fixed truth")?.pose.ptz;
            let angular = (fixed.pan_rad - t.pan_rad + std::f64::consts::PI)
                .rem_euclid(std::f64::consts::TAU)
                - std::f64::consts::PI;
            let honesty = mahalanobis(
                [
                    angular,
                    fixed.tilt_rad - t.tilt_rad,
                    (fixed.focal_px / t.focal_px).ln(),
                ],
                fixed.covariance,
            )?;
            let honest = honesty.is_finite() && (0.0..=11.34).contains(&honesty);
            println!(
                "covariance {}#{n} {}: e^T C^-1 e = {honesty:.6} (3 dof, <= 11.34): {}",
                source.annotations,
                fixed.shot,
                verdict(honest)
            );
            covariance_values
                .entry(fixed.shot.clone())
                .or_default()
                .push(honesty);
            pass &= honest;
            // A bad held-out frame must not be hidden by averaging other frames.
            pass &= px.rms() <= 0.5 && px.max <= 1.5;
        }
    }
    let mut shot_values = Vec::new();
    for fixed in &set.venue.fixed_poses {
        shot_values.push(
            covariance_values
                .get(&fixed.shot)
                .ok_or_else(|| format!("{}: no held-out covariance measurements", fixed.shot))?
                .clone(),
        );
        let (px, inches) = groups
            .get(&fixed.shot)
            .ok_or_else(|| format!("{}: no held-out locked frames", fixed.shot))?;
        let good = px.rms() <= 0.5 && px.max <= 1.5;
        pass &= good;
        println!(
            "fixed {} true: RMS {:.6} max {:.6} px; field RMS {:.6} max {:.6} in; n {}; {}",
            fixed.shot,
            px.rms(),
            px.max,
            inches.rms(),
            inches.max,
            px.n,
            verdict(good)
        );
    }
    if groups.is_empty() {
        return Err("no fixed-pose held-out synthetic measurements".into());
    }
    let (mean, max, honest) = covariance_honesty(&shot_values);
    pass &= honest;
    println!(
        "covariance honesty: {} shots, mean {mean:.6} (<= 6.0), max {max:.6} (<= 11.34): {}",
        shot_values.len(),
        verdict(honest)
    );
    println!("calibrate compare: {}", verdict(pass));
    Ok(pass)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covariance_honesty_judges_every_frame_and_weights_shots_equally() {
        let (mean, max, pass) = covariance_honesty(&[vec![3.0; 10], vec![6.0]]);
        assert!(pass);
        assert_eq!(mean, 4.5);
        assert_eq!(max, 6.0);
        // One frame must fail even if its shot and the venue average pass.
        assert!(!covariance_honesty(&[vec![0.0, 11.35], vec![0.0]]).2);
        // Every individual value passes, but the venue mean does not.
        assert!(!covariance_honesty(&[vec![6.1], vec![6.1]]).2);
        assert!(covariance_honesty(&[vec![11.34], vec![0.66]]).2);
        for invalid in [
            vec![],
            vec![vec![]],
            vec![vec![f64::NAN]],
            vec![vec![f64::INFINITY]],
            vec![vec![-1.0]],
        ] {
            assert!(!covariance_honesty(&invalid).2);
        }
    }
}
