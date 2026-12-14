//! Deterministic calibration checks (M2-03). No images or truth reach the solver.

use super::lm::{self, Problem};
use super::solve::check_profile_corners;
use crate::camera::{LensProfile, LensSample, RadialDistortion};
use crate::geometry::{ImagePoint, ImageSize};

use super::solve::calibrate;
use super::*;
use crate::camera::{CameraModel, CameraMount, MountAttitude, Projection, Ptz};
use crate::conformance::SplitMix64;
use crate::field::{CrownProfile, Surface, SurfaceModel};
use crate::geometry::{FieldPoint, SurfacePoint};
use std::f64::consts::{PI, TAU};
use std::sync::OnceLock;
use std::time::Instant;

#[derive(Clone)]
struct Fixture {
    input: CalInput,
    mount: CameraMount,
    profiles: Vec<LensProfile>,
    truth: Vec<CameraModel>,
    curves: Vec<CentreCurve>,
    surface: SurfaceModel,
}

fn curves() -> Vec<CentreCurve> {
    let mut c = vec![
        CentreCurve::Segment {
            a: [-14.33, -7.62],
            b: [14.33, -7.62],
        },
        CentreCurve::Segment {
            a: [-14.33, 7.62],
            b: [14.33, 7.62],
        },
        CentreCurve::Segment {
            a: [-14.33, -7.62],
            b: [-14.33, 7.62],
        },
        CentreCurve::Segment {
            a: [14.33, -7.62],
            b: [14.33, 7.62],
        },
        CentreCurve::Segment {
            a: [0.0, -7.62],
            b: [0.0, 7.62],
        },
        CentreCurve::Arc {
            centre: [0.0, 0.0],
            radius_m: 1.83,
            start_rad: 0.0,
            sweep_rad: TAU,
        },
    ];
    for side in [-1.0, 1.0] {
        let end = side * 14.33;
        let free = side * (14.33 - 5.79);
        for y in [-1.83, 1.83] {
            c.push(CentreCurve::Segment {
                a: [end, y],
                b: [free, y],
            });
        }
        c.push(CentreCurve::Segment {
            a: [free, -1.83],
            b: [free, 1.83],
        });
        c.push(CentreCurve::Arc {
            centre: [free, 0.0],
            radius_m: 1.83,
            start_rad: 0.0,
            sweep_rad: TAU,
        });
        c.push(CentreCurve::Arc {
            centre: [side * (14.33 - 1.60), 0.0],
            radius_m: 6.75,
            start_rad: if side > 0.0 { PI / 2.0 } else { -PI / 2.0 },
            sweep_rad: PI,
        });
    }
    c
}

fn at(curve: CentreCurve, t: f64) -> [f64; 2] {
    match curve {
        CentreCurve::Segment { a, b } => [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])],
        CentreCurve::Arc {
            centre,
            radius_m,
            start_rad,
            sweep_rad,
        } => {
            let a = start_rad + sweep_rad * t;
            [
                centre[0] + radius_m * a.cos(),
                centre[1] + radius_m * a.sin(),
            ]
        }
    }
}

fn length(curve: CentreCurve) -> f64 {
    match curve {
        CentreCurve::Segment { a, b } => (a[0] - b[0]).hypot(a[1] - b[1]),
        CentreCurve::Arc {
            radius_m,
            sweep_rad,
            ..
        } => radius_m * sweep_rad.abs(),
    }
}

fn inside(curve: CentreCurve, p: [f64; 2]) -> bool {
    match curve {
        CentreCurve::Segment { a, b } => {
            let d = [b[0] - a[0], b[1] - a[1]];
            let t = ((p[0] - a[0]) * d[0] + (p[1] - a[1]) * d[1]) / (d[0] * d[0] + d[1] * d[1]);
            (-1e-8..=1.0 + 1e-8).contains(&t)
        }
        CentreCurve::Arc {
            centre,
            start_rad,
            sweep_rad,
            ..
        } => {
            sweep_rad >= TAU
                || ((p[1] - centre[1]).atan2(p[0] - centre[0]) - start_rad).rem_euclid(TAU)
                    <= sweep_rad + 1e-8
        }
    }
}

fn crossings(a: CentreCurve, b: CentreCurve) -> Vec<[f64; 2]> {
    let mut result = Vec::new();
    match (a, b) {
        (CentreCurve::Segment { a: p, b: q }, CentreCurve::Segment { a: r, b: s }) => {
            let d = [q[0] - p[0], q[1] - p[1]];
            let e = [s[0] - r[0], s[1] - r[1]];
            let cross = d[0] * e[1] - d[1] * e[0];
            if cross.abs() > 1e-8 {
                let t = ((r[0] - p[0]) * e[1] - (r[1] - p[1]) * e[0]) / cross;
                result.push([p[0] + t * d[0], p[1] + t * d[1]]);
            }
        }
        (
            CentreCurve::Segment { a: p, b: q },
            CentreCurve::Arc {
                centre, radius_m, ..
            },
        ) => {
            let d = [q[0] - p[0], q[1] - p[1]];
            let v = [p[0] - centre[0], p[1] - centre[1]];
            let aa = d[0] * d[0] + d[1] * d[1];
            let bb = 2.0 * (v[0] * d[0] + v[1] * d[1]);
            let cc = v[0] * v[0] + v[1] * v[1] - radius_m * radius_m;
            let disc = bb * bb - 4.0 * aa * cc;
            if disc > 1e-8 {
                for sign in [-1.0, 1.0] {
                    let t = (-bb + sign * disc.sqrt()) / (2.0 * aa);
                    result.push([p[0] + t * d[0], p[1] + t * d[1]]);
                }
            }
        }
        (CentreCurve::Arc { .. }, CentreCurve::Segment { .. }) => return crossings(b, a),
        _ => {}
    }
    result.retain(|p| inside(a, *p) && inside(b, *p));
    result
}

fn visible(cam: &CameraModel, surface: &SurfaceModel, xy: [f64; 2]) -> Option<ImagePoint> {
    cam.project(surface.point(SurfacePoint::new(xy[0], xy[1])))
        .filter(|p| p.u >= 48.0 && p.u <= 1872.0 && p.v >= 48.0 && p.v <= 1032.0)
}

fn normal_noise(rng: &mut SplitMix64) -> f64 {
    (-2.0 * rng.unit().max(f64::MIN_POSITIVE).ln()).sqrt() * (TAU * rng.unit()).cos()
}

fn observations(
    cam: &CameraModel,
    surface: &SurfaceModel,
    curves: &[CentreCurve],
    rng: &mut SplitMix64,
) -> Vec<Observation> {
    let mut obs = Vec::new();
    for (i, &a) in curves.iter().enumerate() {
        for (j, &b) in curves.iter().enumerate().skip(i + 1) {
            for xy in crossings(a, b) {
                if let Some(px) = visible(cam, surface, xy) {
                    obs.push(Observation {
                        px,
                        target: Target::Point(xy),
                        label: format!("cross-{i}-{j}"),
                    });
                }
            }
        }
        let n = (length(a) / 0.02).ceil() as usize;
        let mut previous: Option<ImagePoint> = None;
        for k in 0..=n {
            if let Some(px) = visible(cam, surface, at(a, k as f64 / n as f64))
                && previous.is_none_or(|p| p.distance(px) >= 40.0)
            {
                obs.push(Observation {
                    px,
                    target: Target::Curve(a),
                    label: format!("mark-{i}"),
                });
                previous = Some(px);
            }
        }
    }
    for o in &mut obs {
        o.px.u += 0.2 * normal_noise(rng);
        o.px.v += 0.2 * normal_noise(rng);
    }
    obs
}

fn aimed(mount: &CameraMount, aim: [f64; 2], focal_px: f64, surface: &SurfaceModel) -> Ptz {
    let p = surface.point(SurfacePoint::new(aim[0], aim[1]));
    let v = mount
        .attitude
        .matrix()
        .apply_transpose(p.minus(mount.rotation_centre).to_array());
    Ptz {
        pan_rad: v[0].atan2(v[1]),
        tilt_rad: (-v[2]).atan2(v[0].hypot(v[1])),
        focal_px,
    }
}

fn fixture(seed: u64, height: f64) -> Fixture {
    let mount = CameraMount {
        camera: crate::CameraId("synthetic".into()),
        rotation_centre: FieldPoint::new(1.0, -15.5, 7.0),
        attitude: MountAttitude {
            roll_rad: 0.2_f64.to_radians(),
            pitch_rad: -0.2_f64.to_radians(),
        },
        nodal_offset_m: 0.15,
    };
    let base = optics();
    let mut extended = base.clone();
    extended.principal_point = ImagePoint::new(957.0, 542.0);
    for sample in &mut extended.samples {
        sample.focal_px *= 2.0;
    }
    extended.focal_range_px = (3600.0, 72000.0);
    let profiles = vec![base, extended];
    let surface = if height == 0.0 {
        SurfaceModel::Flat
    } else {
        SurfaceModel::Crown(CrownProfile {
            crown_height_m: height,
            half_width_m: 7.62,
        })
    };
    let curves = curves();
    let mut rng = SplitMix64::new(seed);
    let mut frames = Vec::new();
    let mut truth = Vec::new();
    let mut add = |role: FrameRole, lens: usize, focal: f64, aim: [f64; 2]| {
        let cam = CameraModel::from_profile(
            mount.clone(),
            &profiles[lens],
            aimed(&mount, aim, focal, &surface),
        )
        .unwrap();
        frames.push(CalFrame {
            id: format!("frame-{}", frames.len()),
            role,
            lens: if lens == 0 {
                "lens1".into()
            } else {
                "lens1-x2".into()
            },
            obs: observations(&cam, &surface, &curves, &mut rng),
        });
        truth.push(cam);
    };
    for lens in 0..2 {
        for i in 0..5 {
            add(
                FrameRole::Sweep,
                lens,
                1800.0 * 4.0_f64.powf(f64::from(i) / 4.0) * if lens == 0 { 1.0 } else { 2.0 },
                [8.54, 0.0],
            );
        }
    }
    for (shot, focal, aim) in [
        ("wide", 1900.0, [0.0, 0.0]),
        ("medium", 3200.0, [10.0, 0.0]),
        ("tight", 6000.0, [-8.54, 0.0]),
    ] {
        for _ in 0..3 {
            add(FrameRole::Locked { shot: shot.into() }, 0, focal, aim);
        }
    }
    for x in [-9.0, -3.0, 3.0, 9.0] {
        add(FrameRole::Moving, 0, 2500.0, [x, 0.0]);
    }
    Fixture {
        input: CalInput {
            camera: mount.camera.clone(),
            raster: ImageSize::HD_1080,
            approx_centre: FieldPoint::new(1.3, -15.0, 7.2),
            crown_half_width_m: 7.62,
            frames,
            settings: CalSettings::DEFAULT,
        },
        mount,
        profiles,
        truth,
        curves,
        surface,
    }
}

fn solved_flat() -> &'static (Fixture, Calibration) {
    static FLAT: OnceLock<(Fixture, Calibration)> = OnceLock::new();
    FLAT.get_or_init(|| {
        let f = fixture(42, 0.0);
        let start = Instant::now();
        let solved = calibrate(&f.input).unwrap();
        println!("full fixture solve wall time = {:.6} s; frames = {}; observations = {}; iterations = {}; RMS = {:.6} px", start.elapsed().as_secs_f64(), f.input.frames.len(), f.input.frames.iter().map(|f| f.obs.len()).sum::<usize>(), solved.iterations, solved.residual_px_rms);
        (f, solved)
    })
}

fn assert_mount(f: &Fixture, fit: &Calibration) {
    let a = &f.mount;
    let b = &fit.mount.mount;
    println!(
        "centre true {:?}, recovered {:?}; SE {:?}",
        a.rotation_centre, b.rotation_centre, fit.mount.se
    );
    println!(
        "attitude true {:?}, recovered {:?}; nodal true {}, recovered {}",
        a.attitude, b.attitude, a.nodal_offset_m, b.nodal_offset_m
    );
    for (a, b) in a
        .rotation_centre
        .to_array()
        .iter()
        .zip(b.rotation_centre.to_array())
    {
        assert!((a - b).abs() < 0.05);
    }
    assert!((a.attitude.roll_rad - b.attitude.roll_rad).abs() < 0.0005);
    assert!((a.attitude.pitch_rad - b.attitude.pitch_rad).abs() < 0.0005);
    assert!((a.nodal_offset_m - b.nodal_offset_m).abs() < 0.05);
}

#[test]
fn recovers_mount_lens_and_fixed_poses() {
    let (f, fit) = solved_flat();
    assert_mount(f, fit);
    assert_eq!(fit.lenses.len(), 2);
    assert_eq!(fit.fixed_poses.len(), 3);
    assert!(fit.skipped.is_empty(), "{:?}", fit.skipped);
    for (i, lens) in fit.lenses.iter().enumerate() {
        let truth = &f.profiles[i];
        println!(
            "{} principal point true {:?}, recovered {:?}, SE {:?}",
            lens.lens,
            truth.principal_point,
            lens.profile.principal_point,
            lens.principal_point_se_px
        );
        assert!((truth.principal_point.u - lens.profile.principal_point.u).abs() < 0.5);
        assert!((truth.principal_point.v - lens.profile.principal_point.v).abs() < 0.5);
        let (lo, hi) = lens.profile.focal_range_px;
        let mut max: f64 = 0.0;
        for k in 0..64 {
            let focal = if k == 0 {
                lo
            } else if k == 63 {
                hi
            } else {
                (lo.ln() + f64::from(k) / 63.0 * (hi.ln() - lo.ln())).exp()
            };
            let recovered = lens.profile.distortion_at(focal).unwrap();
            let true_k = truth
                .distortion_at(focal.clamp(truth.focal_range_px.0, truth.focal_range_px.1))
                .unwrap();
            let cam = CameraModel::from_profile(
                f.mount.clone(),
                truth,
                Ptz {
                    focal_px: focal.clamp(truth.focal_range_px.0, truth.focal_range_px.1),
                    pan_rad: 0.0,
                    tilt_rad: 0.0,
                },
            )
            .unwrap();
            let corner = truth
                .raster
                .corners()
                .iter()
                .map(|&p| cam.undistort(p).unwrap().radius())
                .fold(0.0, f64::max);
            for r in 0..=64 {
                let radius = corner * f64::from(r) / 64.0;
                max = max.max(
                    focal
                        * (recovered.scale(radius * radius) - true_k.scale(radius * radius)).abs()
                        * radius,
                );
            }
        }
        println!(
            "{} maximum distortion displacement error = {max:.6} px",
            lens.lens
        );
        assert!(max < 1.0);
    }
}

#[test]
fn fixed_poses_reproject_the_held_out_marking_grid() {
    let (f, fit) = solved_flat();
    for shot in &fit.fixed_poses {
        let index = f
            .input
            .frames
            .iter()
            .position(
                |fr| matches!(&fr.role, FrameRole::Locked { shot: name } if name == &shot.shot),
            )
            .unwrap();
        let truth = &f.truth[index];
        let profile = &fit
            .lenses
            .iter()
            .find(|l| l.lens == shot.lens)
            .unwrap()
            .profile;
        let recovered =
            CameraModel::from_profile(fit.mount.mount.clone(), profile, shot.ptz).unwrap();
        let mut errors = Vec::new();
        for &curve in &f.curves {
            let n = (length(curve) / 0.25).ceil() as usize;
            for k in 0..=n {
                let xy = at(curve, k as f64 / n as f64);
                if let Some(p) = visible(truth, &f.surface, xy) {
                    let q = recovered
                        .project(fit.crown.surface.point(SurfacePoint::new(xy[0], xy[1])))
                        .unwrap();
                    errors.push(p.distance(q));
                }
            }
        }
        assert!(errors.len() > 20);
        let rms = (errors.iter().map(|r| r * r).sum::<f64>() / errors.len() as f64).sqrt();
        let max = errors.into_iter().fold(0.0, f64::max);
        println!(
            "{} held-out 0.25 m marking grid RMS {rms:.6} px, max {max:.6} px",
            shot.shot
        );
        assert!(rms < 0.5);
        assert!(max < 1.5);
    }
}

fn mahalanobis(error: [f64; 3], covariance: PoseCovariance) -> f64 {
    // Solve C z = e independently of the solver's information helper.
    let mut a = [[0.0; 4]; 3];
    for i in 0..3 {
        a[i][..3].copy_from_slice(&covariance.m[i]);
        a[i][3] = error[i];
    }
    for i in 0..3 {
        let divisor = a[i][i];
        assert!(divisor > 0.0);
        for value in a[i].iter_mut().skip(i) {
            *value /= divisor;
        }
        let pivot = a[i];
        for (j, row) in a.iter_mut().enumerate() {
            if i == j {
                continue;
            }
            let factor = row[i];
            for k in i..4 {
                row[k] -= factor * pivot[k];
            }
        }
    }
    (0..3).map(|i| error[i] * a[i][3]).sum()
}

#[test]
fn conditional_covariance_control_with_known_mount_and_optics() {
    let mut total = 0.0;
    let mut count = 0;
    for seed in 50..58 {
        let f = fixture(seed, 0.0);
        for shot in ["wide", "medium", "tight"] {
            let sources: Vec<_> = f
                .input
                .frames
                .iter()
                .enumerate()
                .filter(
                    |(_, fr)| matches!(&fr.role, FrameRole::Locked { shot: name } if name == shot),
                )
                .map(|(i, _)| i)
                .collect();
            let cam = &f.truth[sources[0]];
            let observations: Vec<_> = sources
                .iter()
                .flat_map(|&i| f.input.frames[i].obs.clone())
                .collect();
            let (ptz, covariance) =
                super::solve::fit_known_model(cam.clone(), &observations, 7.62).unwrap();
            total += mahalanobis(
                [
                    (ptz.pan_rad - cam.pose.ptz.pan_rad + PI).rem_euclid(TAU) - PI,
                    ptz.tilt_rad - cam.pose.ptz.tilt_rad,
                    (ptz.focal_px / cam.pose.ptz.focal_px).ln(),
                ],
                covariance,
            );
            count += 1;
        }
    }
    let mean = total / f64::from(count);
    println!(
        "known-mount/known-optics conditional covariance control, {count} poses: mean = {mean:.6}"
    );
    assert!((0.5..=6.0).contains(&mean));
}

#[test]
fn fixed_pose_covariance_is_honest() {
    let mut total = 0.0;
    let mut count = 0;
    for seed in 50..58 {
        let f = fixture(seed, 0.0);
        let fit = calibrate(&f.input).unwrap();
        let mut seed_total = 0.0;
        for shot in &fit.fixed_poses {
            let index = f
                .input
                .frames
                .iter()
                .position(
                    |fr| matches!(&fr.role, FrameRole::Locked { shot: name } if name == &shot.shot),
                )
                .unwrap();
            let truth = f.truth[index].pose.ptz;
            let error = [
                (shot.ptz.pan_rad - truth.pan_rad + PI).rem_euclid(TAU) - PI,
                shot.ptz.tilt_rad - truth.tilt_rad,
                (shot.ptz.focal_px / truth.focal_px).ln(),
            ];
            let value = mahalanobis(error, shot.covariance);
            println!(
                "covariance seed {seed} shot {}: e^T C^-1 e = {value:.6}",
                shot.shot
            );
            seed_total += value;
            count += 1;
        }
        total += seed_total;
    }
    let mean = total / f64::from(count);
    println!("fixed-pose covariance mean over eight seeds / {count} poses = {mean:.6} (3 dof)");
    assert!((0.5..=6.0).contains(&mean));
}

#[test]
fn crown_stays_flat_on_a_flat_court() {
    let (_, fit) = solved_flat();
    println!(
        "flat crown h = {} m, SE = {} m",
        fit.crown.height_m, fit.crown.se_m
    );
    assert!(!fit.crown.adopted);
    assert_eq!(fit.crown.surface, SurfaceModel::Flat);
    assert!(fit.crown.height_m.abs() < 3.0 * fit.crown.se_m);
}

#[test]
fn crown_adopted_when_the_surface_is_crowned() {
    let f = fixture(43, 0.04);
    let fit = calibrate(&f.input).unwrap();
    println!(
        "crowned h = {} m, SE = {} m",
        fit.crown.height_m, fit.crown.se_m
    );
    assert!(fit.crown.adopted);
    assert!((fit.crown.height_m - 0.04).abs() < 3.0 * fit.crown.se_m);
}

#[test]
fn refuses_too_few_points() {
    let mut f = fixture(1, 0.0);
    for frame in &mut f.input.frames {
        frame.obs.truncate(2);
    }
    assert!(matches!(
        calibrate(&f.input),
        Err(CalError::TooFewObservations { .. })
    ));
}

#[test]
fn refuses_without_a_sweep() {
    let mut f = fixture(1, 0.0);
    f.input.frames.retain(|fr| fr.role != FrameRole::Sweep);
    assert!(matches!(
        calibrate(&f.input),
        Err(CalError::NoZoomRange { .. })
    ));
}

#[test]
fn rejects_inconsistent_or_nonfinite_input() {
    let f = fixture(1, 0.0);
    let mut duplicate = f.input.clone();
    duplicate.frames.push(duplicate.frames[0].clone());
    assert!(matches!(
        calibrate(&duplicate),
        Err(CalError::BadInput { .. })
    ));
    let mut nonfinite = f.input.clone();
    nonfinite.frames[0].obs[0].px.u = f64::NAN;
    assert!(matches!(
        calibrate(&nonfinite),
        Err(CalError::BadInput { .. })
    ));
    let mut width = f.input.clone();
    width.crown_half_width_m = 0.0;
    assert!(matches!(calibrate(&width), Err(CalError::BadInput { .. })));
    let mut lens = f.input.clone();
    lens.frames[11].lens = "different".into();
    assert!(matches!(calibrate(&lens), Err(CalError::BadInput { .. })));
}

struct Quadratic;
impl Problem for Quadratic {
    fn residuals(&self, x: &[f64], _: Option<usize>, _: &[f64]) -> Vec<f64> {
        vec![2.0 * (x[0] - 3.0), 0.01 * (x[1] + 7.0), x[0] - 3.0]
    }
}

#[test]
fn lm_solves_unequally_scaled_parameters_and_covariance() {
    let fit = lm::solve(&Quadratic, vec![0.0, 0.0], &[1e-6, 1e-6]).unwrap();
    assert!((fit.x[0] - 3.0).abs() < 1e-9);
    assert!((fit.x[1] + 7.0).abs() < 1e-9);
    let inverse = lm::information_inverse(&fit.jacobian).unwrap();
    assert!((inverse[0][0] - 0.2).abs() < 1e-8);
    assert!((inverse[1][1] - 10_000.0).abs() < 1e-4);
}

#[test]
fn lm_refuses_singular_information_without_inventing_covariance() {
    assert!(lm::information_inverse(&[vec![1.0, 1.0], vec![1.0, 1.0]]).is_none());
}

fn optics() -> LensProfile {
    LensProfile {
        raster: ImageSize::HD_1080,
        principal_point: ImagePoint::new(963.0, 537.5),
        samples: [
            (1800.0, -0.06, 0.004),
            (3600.0, -0.03, 0.002),
            (7200.0, -0.012, 0.0005),
            (14400.0, -0.005, 0.0),
            (36000.0, -0.002, 0.0),
        ]
        .into_iter()
        .map(|(focal_px, k1, k2)| LensSample {
            focal_px,
            distortion: RadialDistortion { k1, k2 },
        })
        .collect(),
        focal_range_px: (1800.0, 36000.0),
        max_valid_radius: 0.9,
    }
}

#[test]
fn corner_check_covers_the_whole_focal_range() {
    check_profile_corners(&optics()).unwrap();
    let mut bad = optics();
    bad.focal_range_px = (1800.0, 2000.0);
    bad.samples = vec![
        LensSample {
            focal_px: 1800.0,
            distortion: RadialDistortion::NONE,
        },
        LensSample {
            focal_px: 2000.0,
            distortion: RadialDistortion { k1: -0.5, k2: 0.0 },
        },
    ];
    bad.max_valid_radius = bad.samples[1].distortion.conditioned_radius();
    // The old shortest-focal-only check succeeds. The whole-range check must not.
    bad.check().unwrap();
    assert!(
        matches!(check_profile_corners(&bad), Err(super::ProfileFault::Corner { focal_px, .. }) if focal_px > 1800.0)
    );
}
