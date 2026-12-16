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

#[test]
fn held_out_residuals_share_solver_rows_and_refuse_unevaluable_data() {
    let f = fixture(1, 0.0);
    let cam = &f.truth[0];
    let p = cam
        .project(f.surface.point(SurfacePoint::new(0.0, 0.0)))
        .unwrap();
    let obs = Observation {
        px: ImagePoint::new(p.u + 3.0, p.v - 4.0),
        target: Target::Point([0.0, 0.0]),
        label: "centre".into(),
    };
    assert_eq!(
        solve::frame_residuals(cam, &f.surface, std::slice::from_ref(&obs)).unwrap(),
        vec![-3.0, 4.0]
    );
    let curve = Observation {
        px: p,
        target: Target::Curve(CentreCurve::Segment {
            a: [-1.0, 0.0],
            b: [1.0, 0.0],
        }),
        label: "line".into(),
    };
    let rows = solve::frame_residuals(cam, &f.surface, &[curve]).unwrap();
    assert_eq!(rows.len(), 1);
    assert!(rows[0].abs() < 1e-8);
    let mut bad = obs;
    bad.px.u = f64::NAN;
    assert!(solve::frame_residuals(cam, &f.surface, &[bad]).is_err());
    assert!(solve::frame_residuals(cam, &f.surface, &[]).is_err());
}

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
                && previous.is_none_or(|p| p.distance(px) >= 80.0)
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
                FrameRole::Sweep {
                    sweep: format!("sweep-{lens}"),
                },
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
    for x in [-6.0, 6.0] {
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
            fixed_focal: Vec::new(),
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
fn line_only_sparse_noisy_frames_converge() {
    let mut f = fixture(73, 0.0);
    // High-side centre from the second proof recipe; the operator's offset
    // is the proof script's (+1.5, -2.0, +1.0) m, not a near-truth pose seed.
    f.mount.rotation_centre = FieldPoint::new(-1.524071099, -17.086296394, 7.275377172);
    f.input.approx_centre = FieldPoint::new(-0.024071099, -19.086296394, 8.275377172);
    let mut rng = SplitMix64::new(73);
    for i in 0..f.input.frames.len() {
        let (lens, focal, aim) = match i {
            0..=4 => (
                0,
                1800.0 * (6000.0_f64 / 1800.0).powf(i as f64 / 4.0),
                [-8.54, 0.0],
            ),
            5..=9 => (1, 3600.0 * 2.5_f64.powf((i - 5) as f64 / 4.0), [-8.54, 0.0]),
            10..=12 => (0, 1900.0, [0.0, 0.0]),
            13..=15 => (0, 3200.0, [-11.43, 0.0]),
            16..=18 => (0, 5000.0, [8.54, 0.0]),
            _ => (0, 2500.0, [if i == 19 { -6.0 } else { 6.0 }, 0.0]),
        };
        f.truth[i] = CameraModel::from_profile(
            f.mount.clone(),
            &f.profiles[lens],
            aimed(&f.mount, aim, focal, &f.surface),
        )
        .unwrap();
        f.input.frames[i].obs = observations(&f.truth[i], &f.surface, &f.curves, &mut rng);
    }
    for (frame, cam) in f.input.frames.iter_mut().zip(&f.truth) {
        let mut by_label = std::collections::BTreeMap::<String, Vec<Observation>>::new();
        for o in frame
            .obs
            .drain(..)
            .filter(|o| matches!(o.target, Target::Curve(_)))
        {
            by_label.entry(o.label.clone()).or_default().push(o);
        }
        // Sparse annotation traces, not dense crossings: at most twenty
        // scalar rows per frame, spread across the visible marking labels.
        for i in 0..20 {
            let labels = by_label.len();
            let obs = by_label.values().nth(i % labels).unwrap();
            let mut o = obs[(i / labels) * (obs.len() - 1) / (20 / labels).max(1)].clone();
            o.px.u += 3.0 * normal_noise(&mut rng);
            o.px.v += 3.0 * normal_noise(&mut rng);
            // Like the rendered proof, 3 px is CLICK error, not the
            // post-snap normal residual. Model the snap geometrically here
            // (no renderer): keep its noisy along-curve location and add
            // 0.03 px localisation noise to the snapped pixel. The production
            // solver sees only these sparse observations, never the truth.
            let hit = f.surface.intersect(&cam.pixel_ray(o.px).unwrap()).unwrap();
            let Target::Curve(curve) = o.target else {
                unreachable!()
            };
            let xy = match curve {
                CentreCurve::Segment { a, b } => {
                    let dx = b[0] - a[0];
                    let dy = b[1] - a[1];
                    let t = ((hit.x - a[0]) * dx + (hit.y - a[1]) * dy) / (dx * dx + dy * dy);
                    [a[0] + t * dx, a[1] + t * dy]
                }
                CentreCurve::Arc {
                    centre, radius_m, ..
                } => {
                    let dx = hit.x - centre[0];
                    let dy = hit.y - centre[1];
                    let scale = radius_m / dx.hypot(dy);
                    [centre[0] + dx * scale, centre[1] + dy * scale]
                }
            };
            o.px = cam
                .project(f.surface.point(SurfacePoint::new(xy[0], xy[1])))
                .unwrap();
            o.px.u += 0.03 * normal_noise(&mut rng);
            o.px.v += 0.03 * normal_noise(&mut rng);
            frame.obs.push(o);
        }
    }
    // A zoom-out returns to the same holds without declaring their focal
    // lengths equal: they remain independent fitted samples, as in the proof.
    for source in [2, 0, 7, 5] {
        let mut frame = f.input.frames[source].clone();
        frame.id = format!("return-{source}");
        for o in &mut frame.obs {
            o.px.u += 0.03 * normal_noise(&mut rng);
            o.px.v += 0.03 * normal_noise(&mut rng);
        }
        f.input.frames.push(frame);
        f.truth.push(f.truth[source].clone());
    }
    // Three outward holds per lens plus two returning holds exercise the
    // duplicate-knot failure. Moving frames add runtime, not coverage of this
    // regression; retain all three tuning frames of every locked shot.
    let retained = [0, 2, 4, 5, 7, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18];
    (f.input.frames, f.truth) = f
        .input
        .frames
        .into_iter()
        .zip(f.truth)
        .enumerate()
        .filter(|(i, _)| *i >= 21 || retained.contains(i))
        .map(|(_, pair)| pair)
        .unzip();
    let start = Instant::now();
    let fit = calibrate(&f.input).unwrap();
    println!(
        "sparse line-only solve wall time = {:.6} s, RMS = {} px",
        start.elapsed().as_secs_f64(),
        fit.residual_px_rms
    );
    assert_eq!(fit.fixed_poses.len(), 3, "{:?}", fit.skipped);
    assert_mount(&f, &fit);
    assert_lenses(&f, &fit);
    assert_fixed_grid(&f, &fit);
    for lens in &fit.lenses {
        // Step evidence remains independently fitted, and must also have a
        // conservative valid radius when consumed as a profile by file I/O.
        assert!(
            lens.steps
                .iter()
                .all(|s| lens.profile.max_valid_radius <= s.distortion.conditioned_radius())
        );
        file::LensFile::from_fit(lens, 1.0).to_toml().unwrap();
    }
}

#[test]
fn recovers_mount_lens_and_fixed_poses() {
    let (f, fit) = solved_flat();
    assert_mount(f, fit);
    assert_eq!(fit.lenses.len(), 2);
    assert_eq!(fit.fixed_poses.len(), 3);
    assert!(fit.skipped.is_empty(), "{:?}", fit.skipped);
    assert_lenses(f, fit);
}

fn assert_lenses(f: &Fixture, fit: &Calibration) {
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
    assert_fixed_grid(f, fit);
}

fn assert_fixed_grid(f: &Fixture, fit: &Calibration) {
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

fn covariance_case(seed: u64) -> (Fixture, Calibration) {
    // The covariance property needs both sweeps and all three locked
    // shots, not moving frames or repeated tuning frames. Use three
    // steps per sweep (including the distortion-table knots), one frame
    // per shot, and no moving frames for this eight-seed experiment.
    let mut f = fixture(seed, 0.0);
    let retained = [0, 2, 4, 5, 7, 9, 10, 13, 16];
    f.input.frames = f
        .input
        .frames
        .into_iter()
        .enumerate()
        .filter(|(i, _)| retained.contains(i))
        .map(|(_, f)| f)
        .collect();
    f.truth = f
        .truth
        .into_iter()
        .enumerate()
        .filter(|(i, _)| retained.contains(i))
        .map(|(_, c)| c)
        .collect();
    let fit = calibrate(&f.input).unwrap();
    println!(
        "independent error model seed {seed}: within {:.6} px, between {:.6} px, clusters {}",
        fit.error_model.within_px, fit.error_model.between_px, fit.error_model.clusters
    );
    (f, fit)
}

#[test]
fn fixed_pose_covariance_is_honest() {
    let mut total = 0.0;
    let mut count = 0;
    let solved = std::thread::scope(|scope| {
        let handles: Vec<_> = (50..58)
            .map(|seed| scope.spawn(move || covariance_case(seed)))
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect::<Vec<_>>()
    });
    for (seed, (f, fit)) in (50..58).zip(solved) {
        assert!(fit.skipped.is_empty(), "{:?}", fit.skipped);
        assert_eq!(fit.fixed_poses.len(), 3);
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

fn zoom_stop_case(ratio: f64) -> Fixture {
    let mut f = fixture(42, 0.0);
    let mut rng = SplitMix64::new(142);
    for (frame, cam) in f.input.frames.iter_mut().zip(&mut f.truth) {
        if matches!(&frame.role, FrameRole::Locked { shot } if shot == "wide") {
            // The physical stop holds the end distortion, including just
            // outside the measured span. Never extrapolate its polynomial.
            cam.pose.ptz.focal_px = 1800.0 * ratio;
            cam.pose.distortion = f.profiles[0].samples[0].distortion;
            frame.obs = observations(cam, &f.surface, &f.curves, &mut rng);
        }
    }
    let retained = [0, 2, 4, 5, 7, 9, 10, 13, 16];
    (f.input.frames, f.truth) = f
        .input
        .frames
        .into_iter()
        .zip(f.truth)
        .enumerate()
        .filter(|(i, _)| retained.contains(i))
        .map(|(_, pair)| pair)
        .unzip();
    f
}

#[test]
fn locked_zoom_stop_inside_end_tolerance_has_a_fixed_pose() {
    let f = zoom_stop_case(0.997);
    let start = Instant::now();
    let fit = calibrate(&f.input).unwrap();
    let lens = &fit.lenses[0];
    let fmin = lens.steps.first().unwrap().focal_px;
    println!(
        "zoom stop: minimum step {fmin:.6}, written range {:?}, wall {:.6} s",
        lens.profile.focal_range_px,
        start.elapsed().as_secs_f64()
    );
    assert!(fit.fixed_poses.iter().any(|p| p.shot == "wide"));
    assert!(lens.profile.focal_range_px.0 <= fmin / 1.01 * (1.0 + 1e-12));
    // The file must retain the one written range, not reconstruct the span.
    let text = file::LensFile::from_fit(lens, 1.0).to_toml().unwrap();
    let written = file::LensFile::parse(&text).unwrap().profile().unwrap();
    assert_eq!(written.focal_range_px, lens.profile.focal_range_px);
    check_profile_corners(&written).unwrap();
}

#[test]
fn locked_zoom_stop_outside_end_tolerance_is_refused() {
    let f = zoom_stop_case(0.97);
    let error = calibrate(&f.input).unwrap_err();
    println!("bounded zoom-stop refusal: {error}");
    assert!(matches!(error, CalError::FocalOutsideProfile { .. }));
}

#[test]
fn hand_frames_use_both_written_end_tolerances() {
    let (_, fit) = solved_flat();
    let lens = &fit.lenses[0];
    let profile = &lens.profile;
    let swept_min = lens.steps.first().unwrap().focal_px;
    let swept_max = lens.steps.last().unwrap().focal_px;
    for (focal, accepted) in [
        (swept_min * 0.995, true),
        (swept_min * 0.97, false),
        (swept_max * 1.005, true),
        (swept_max * 1.03, false),
    ] {
        let aim = if focal < swept_min {
            [0.0, 0.0]
        } else {
            [-8.54, 0.0]
        };
        let mut cam = CameraModel::from_profile(
            fit.mount.mount.clone(),
            profile,
            aimed(
                &fit.mount.mount,
                aim,
                focal.clamp(profile.focal_range_px.0, profile.focal_range_px.1),
                &fit.crown.surface,
            ),
        )
        .unwrap();
        cam.pose.ptz.focal_px = focal;
        let obs = observations(
            &cam,
            &fit.crown.surface,
            &curves(),
            &mut SplitMix64::new(171),
        );
        let result = solve::solve_frame_pose(
            &fit.mount.mount,
            profile,
            &fit.crown.surface,
            profile.raster,
            &obs,
            Some(cam.pose.ptz),
        );
        println!("hand zoom-stop focal {focal:.6}, accepted {accepted}: {result:?}");
        if accepted {
            let (p, k, _, _) = result.unwrap();
            assert_eq!(profile.distortion_at(p.focal_px), Some(k));
        } else {
            assert!(matches!(result, Err(CalError::FocalOutsideProfile { .. })));
        }
    }
}

#[test]
fn focal_end_ratio_is_finite_and_bounded() {
    let mut f = fixture(1, 0.0);
    for ratio in [
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        0.99,
        1.0,
        1.050001,
    ] {
        f.input.settings.focal_end_ratio = ratio;
        assert!(
            matches!(calibrate(&f.input), Err(CalError::BadInput { .. })),
            "{ratio}"
        );
    }
    // Valid endpoints get past settings validation (the empty dataset is
    // deliberately refused later, without paying for another fit).
    f.input.frames.clear();
    for ratio in [1.000001, 1.05] {
        f.input.settings.focal_end_ratio = ratio;
        assert!(matches!(
            calibrate(&f.input),
            Err(CalError::TooFewObservations { .. })
        ));
    }
}

mod normal_errors;

#[test]
fn bias_floor_is_finite_nonnegative_and_zero_is_allowed() {
    let mut f = fixture(1, 0.0);
    f.input.frames.clear();
    for floor in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -0.001] {
        f.input.settings.bias_floor_px = floor;
        assert!(
            matches!(calibrate(&f.input), Err(CalError::BadInput { .. })),
            "floor {floor}"
        );
    }
    for floor in [0.0, 0.05, 1.0] {
        f.input.settings.bias_floor_px = floor;
        assert!(matches!(
            calibrate(&f.input),
            Err(CalError::TooFewObservations { .. })
        ));
    }
}

#[test]
fn shared_image_shift_is_not_exchangeable_around_an_arc() {
    let f = fixture(50, 0.0);
    let cam = &f.truth[10];
    let curve = f.curves[5];
    let mut obs = Vec::new();
    for t in [0.0, 0.5] {
        let xy = at(curve, t);
        let mut px = cam
            .project(f.surface.point(SurfacePoint::new(xy[0], xy[1])))
            .unwrap();
        px.u += 0.3;
        obs.push(Observation {
            px,
            target: Target::Curve(curve),
            label: "same-arc".into(),
        });
    }
    let r = solve::frame_residuals(cam, &f.surface, &obs).unwrap();
    println!("same +0.3 px image shift, opposite sides of same arc: normal residuals {r:?}");
    // A random shared horizontal shift therefore gives negative cross-row
    // covariance here. sigma_b^2 * 1*1^T can only give nonnegative entries.
    assert!(r[0] * r[1] < 0.0);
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
fn field_error_is_the_floor_distance_to_the_marking() {
    let f = fixture(9, 0.0);
    let cam = &f.truth[10];
    // A crossing and a straight line seen exactly: no floor error.
    let point = [0.0, 0.0];
    let px = visible(cam, &f.surface, point).unwrap();
    let exact = Observation {
        px,
        target: Target::Point(point),
        label: "p".into(),
    };
    assert!(solve::field_error_m(cam, &f.surface, &exact).unwrap() < 1e-6);
    // The same pixel read as a crossing 0.1 m away along x.
    let off = Observation {
        target: Target::Point([0.1, 0.0]),
        ..exact.clone()
    };
    let d = solve::field_error_m(cam, &f.surface, &off).unwrap();
    assert!((d - 0.1).abs() < 1e-6, "{d}");
    // A point 0.05 m off a straight marking: the signed distance has that size.
    let line = CentreCurve::Segment {
        a: [-5.0, 0.0],
        b: [5.0, 0.0],
    };
    let px = visible(cam, &f.surface, [1.0, 0.05]).unwrap();
    let on_line = Observation {
        px,
        target: Target::Curve(line),
        label: "l".into(),
    };
    let d = solve::field_error_m(cam, &f.surface, &on_line).unwrap();
    assert!((d.abs() - 0.05).abs() < 1e-6, "{d}");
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
    f.input
        .frames
        .retain(|fr| !matches!(fr.role, FrameRole::Sweep { .. }));
    assert!(matches!(
        calibrate(&f.input),
        Err(CalError::NoZoomRange { .. })
    ));
}

#[test]
fn refuses_a_short_zoom_range() {
    let mut f = fixture(44, 0.0);
    let mut rng = SplitMix64::new(44);
    for i in 0..10 {
        let focal = 3000.0 * 1.2_f64.powf((i % 5) as f64 / 4.0) * if i < 5 { 1.0 } else { 2.0 };
        let mut cam = f.truth[i].clone();
        cam.pose.ptz.focal_px = focal;
        cam.pose.distortion = f.profiles[usize::from(i >= 5)]
            .distortion_at(focal)
            .unwrap();
        f.input.frames[i].obs = observations(&cam, &f.surface, &f.curves, &mut rng);
    }
    let error = calibrate(&f.input).unwrap_err();
    println!("short-zoom refusal: {error}");
    assert!(
        matches!(error, CalError::NoZoomRange { detail, .. } if detail.contains("spanning ratio"))
    );
}

/// D-052: the fixture without its sweeps, each locked shot its own
/// fixed-focal lens; the moving frames ride the wide lens.
fn fixed_focal_fixture(seed: u64) -> Fixture {
    let mut f = fixture(seed, 0.0);
    let keep: Vec<bool> = f
        .input
        .frames
        .iter()
        .map(|fr| !matches!(fr.role, FrameRole::Sweep { .. }))
        .collect();
    let mut i = 0;
    f.truth.retain(|_| {
        i += 1;
        keep[i - 1]
    });
    f.input
        .frames
        .retain(|fr| !matches!(fr.role, FrameRole::Sweep { .. }));
    for frame in &mut f.input.frames {
        frame.lens = match &frame.role {
            FrameRole::Locked { shot } => shot.clone(),
            _ => "wide".into(),
        };
    }
    f.input.fixed_focal = vec!["wide".into(), "medium".into(), "tight".into()];
    f
}

#[test]
fn fixed_focal_lenses_calibrate_without_a_sweep() {
    let f = fixed_focal_fixture(42);
    let fit = calibrate(&f.input).unwrap();
    assert_mount(&f, &fit);
    assert_eq!(fit.lenses.len(), 3);
    assert_eq!(fit.fixed_poses.len(), 3);
    // The moving frames are not part of the joint fit on a fixed-focal lens.
    assert_eq!(fit.skipped.len(), 2, "{:?}", fit.skipped);
    assert!(fit.skipped.iter().all(|s| s.reason.contains("fixed-focal")));
    let ratio = f.input.settings.focal_end_ratio;
    for lens in &fit.lenses {
        assert_eq!(lens.profile.samples.len(), 1, "{}", lens.lens);
        let focal = lens.profile.samples[0].focal_px;
        let truth = match lens.lens.as_str() {
            "wide" => 1900.0,
            "medium" => 3200.0,
            _ => 6000.0,
        };
        println!("{} focal true {truth}, recovered {focal:.3}", lens.lens);
        assert!((focal / truth - 1.0).abs() < 0.005);
        let (lo, hi) = lens.profile.focal_range_px;
        assert!((lo * ratio / focal - 1.0).abs() < 1e-9);
        assert!((hi / ratio / focal - 1.0).abs() < 1e-9);
        // One head and lens: every fixed-focal lens reports one shared point.
        assert_eq!(
            lens.profile.principal_point,
            fit.lenses[0].profile.principal_point
        );
    }
    assert!(fit.notes.iter().any(|n| n.contains("fixed-focal")));
    assert_fixed_grid(&f, &fit);
}

#[test]
fn fixed_focal_refuses_a_sweep_and_a_second_shot() {
    let mut f = fixed_focal_fixture(5);
    f.input.frames[0].role = FrameRole::Sweep {
        sweep: "sweep-0".into(),
    };
    let error = calibrate(&f.input).unwrap_err();
    assert!(error.to_string().contains("fixed-focal"), "{error}");
    let mut f = fixed_focal_fixture(5);
    for frame in &mut f.input.frames {
        if matches!(&frame.role, FrameRole::Locked { shot } if shot == "medium") {
            frame.lens = "wide".into();
        }
    }
    let error = calibrate(&f.input).unwrap_err();
    assert!(error.to_string().contains("fixed-focal"), "{error}");
}

#[test]
fn fixed_focal_lens_without_a_usable_frame_is_refused() {
    let mut f = fixed_focal_fixture(6);
    for frame in &mut f.input.frames {
        if frame.lens == "tight" {
            frame.obs.truncate(2);
        }
    }
    let error = calibrate(&f.input).unwrap_err();
    println!("fixed-focal refusal: {error}");
    assert!(
        matches!(&error, CalError::TooFewObservations { detail } if detail.contains("tight")),
        "{error}"
    );
}

// One contaminated solve covers independent rejection/reporting assertions,
// rather than paying for three identical truth-free searches in debug.
type Contaminated = (
    Fixture,
    Calibration,
    Vec<(String, String)>,
    Vec<(String, String)>,
);

fn solved_contaminated() -> &'static Contaminated {
    static SOLVED: OnceLock<Contaminated> = OnceLock::new();
    SOLVED.get_or_init(|| {
        let mut f = fixture(42, 0.0);
        let mut extent = Vec::new();
        let mut outliers = Vec::new();
        // Continue the positive lane's two side lines 0.5 m past the free-throw end.
        for i in [0, 1, 2, 13] {
            for (j, y) in [-1.83, 1.83].into_iter().enumerate() {
                let curve = CentreCurve::Segment {
                    a: [14.33, y],
                    b: [8.54, y],
                };
                let px = visible(&f.truth[i], &f.surface, [8.04, y]).unwrap();
                let label = format!("injected-extent-{i}-{j}");
                extent.push((f.input.frames[i].id.clone(), label.clone()));
                f.input.frames[i].obs.push(Observation {
                    px,
                    target: Target::Curve(curve),
                    label,
                });
            }
        }
        for i in [0, 5, 10, 13, 19] {
            let mut obs = f.input.frames[i]
                .obs
                .iter()
                .find(|o| matches!(o.target, Target::Point(_)))
                .unwrap()
                .clone();
            obs.px.u += 15.0;
            obs.px.v -= 15.0;
            obs.label = format!("injected-outlier-{i}");
            outliers.push((f.input.frames[i].id.clone(), obs.label.clone()));
            f.input.frames[i].obs.push(obs);
        }
        let mut sparse = f.input.frames[19].clone();
        sparse.id = "sparse-frame".into();
        sparse.obs.truncate(3);
        f.input.frames.push(sparse);
        let fit = calibrate(&f.input).unwrap();
        println!("contaminated fixture: injected extent = {}, injected outliers = {}, dropped extent = {}, dropped outliers = {}, skipped = {}", extent.len(), outliers.len(), fit.dropped.iter().filter(|d| matches!(d.reason, DropReason::OutsideExtent { .. })).count(), fit.dropped.iter().filter(|d| matches!(d.reason, DropReason::Outlier { .. })).count(), fit.skipped.len());
        (f, fit, extent, outliers)
    })
}

#[test]
fn skips_a_frame_with_too_few_residuals() {
    let (_, fit, _, _) = solved_contaminated();
    assert_eq!(fit.skipped.len(), 1);
    assert_eq!(fit.skipped[0].frame, "sparse-frame");
    assert!(fit.skipped[0].reason.contains("scalar residuals"));
    assert!(fit.frames.iter().all(|f| f.id != "sparse-frame"));
}

#[test]
fn drops_curve_samples_beyond_the_painted_extent() {
    let (f, fit, injected, _) = solved_contaminated();
    for (frame, label) in injected {
        let dropped: Vec<_> = fit
            .dropped
            .iter()
            .filter(|d| &d.frame == frame && &d.label == label)
            .collect();
        assert_eq!(dropped.len(), 1);
        assert!(
            matches!(dropped[0].reason, DropReason::OutsideExtent { by_m } if (0.45..0.55).contains(&by_m))
        );
    }
    assert_mount(f, fit);
    assert_lenses(f, fit);
    assert_fixed_grid(f, fit);
    for frame in &fit.frames {
        assert_eq!(
            frame.dropped,
            fit.dropped.iter().filter(|d| d.frame == frame.id).count()
        );
    }
}

#[test]
fn drops_gross_outliers() {
    let (f, fit, _, injected) = solved_contaminated();
    for (frame, label) in injected {
        let dropped: Vec<_> = fit
            .dropped
            .iter()
            .filter(|d| &d.frame == frame && &d.label == label)
            .collect();
        assert_eq!(dropped.len(), 1);
        assert!(
            matches!(dropped[0].reason, DropReason::Outlier { sigmas } if sigmas > CalSettings::DEFAULT.outlier_sigmas)
        );
    }
    assert_mount(f, fit);
    assert_lenses(f, fit);
    assert_fixed_grid(f, fit);
}

#[test]
fn solve_frame_pose_recovers_a_held_out_frame() {
    let (f, fit) = solved_flat();
    let lens = &fit.lenses[0].profile;
    let true_ptz = aimed(&f.mount, [-3.0, 1.0], 2700.0, &f.surface);
    let truth = CameraModel::from_profile(f.mount.clone(), &f.profiles[0], true_ptz).unwrap();
    let obs = observations(&truth, &f.surface, &f.curves, &mut SplitMix64::new(71));
    for approx in [
        None,
        Some(Ptz {
            pan_rad: true_ptz.pan_rad + 0.01,
            tilt_rad: true_ptz.tilt_rad - 0.01,
            focal_px: 2800.0,
        }),
    ] {
        let (ptz, distortion, rms, count) = super::solve::solve_frame_pose(
            &fit.mount.mount,
            lens,
            &fit.crown.surface,
            f.input.raster,
            &obs,
            approx,
        )
        .unwrap();
        assert_eq!(distortion, lens.distortion_at(ptz.focal_px).unwrap());
        assert_eq!(
            count,
            obs.iter()
                .map(|o| if matches!(o.target, Target::Point(_)) {
                    2
                } else {
                    1
                })
                .sum::<usize>()
        );
        assert!(rms < 0.3);
        let recovered = CameraModel::from_profile(fit.mount.mount.clone(), lens, ptz).unwrap();
        let errors: Vec<_> = f
            .curves
            .iter()
            .flat_map(|&curve| {
                let n = (length(curve) / 0.25).ceil() as usize;
                (0..=n)
                    .filter_map(|k| {
                        let xy = at(curve, k as f64 / n as f64);
                        visible(&truth, &f.surface, xy).map(|p| {
                            p.distance(
                                recovered
                                    .project(
                                        fit.crown.surface.point(SurfacePoint::new(xy[0], xy[1])),
                                    )
                                    .unwrap(),
                            )
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        let true_rms = (errors.iter().map(|e| e * e).sum::<f64>() / errors.len() as f64).sqrt();
        println!(
            "held-out frame true reprojection RMS = {true_rms:.6} px; fitted residual RMS = {rms:.6} px; rows = {count}"
        );
        assert!(true_rms < 0.5);
    }
    assert!(matches!(
        super::solve::solve_frame_pose(
            &fit.mount.mount,
            lens,
            &fit.crown.surface,
            f.input.raster,
            &obs[..2],
            None
        ),
        Err(CalError::TooFewObservations { .. })
    ));
    let mut narrow = lens.clone();
    narrow.focal_range_px = (3000.0, 4000.0);
    assert!(matches!(
        super::solve::solve_frame_pose(
            &fit.mount.mount,
            &narrow,
            &fit.crown.surface,
            f.input.raster,
            &obs,
            Some(true_ptz)
        ),
        Err(CalError::FocalOutsideProfile { .. })
    ));
}

#[test]
fn sweep_head_is_shared_and_lenses_cannot_mix() {
    let (f, fit) = solved_flat();
    for lens in ["lens1", "lens1-x2"] {
        let steps: Vec<_> = fit
            .frames
            .iter()
            .filter(|fr| fr.lens == lens && matches!(fr.role, FrameRole::Sweep { .. }))
            .collect();
        assert_eq!(steps.len(), 5);
        assert!(
            steps.iter().all(|s| s.ptz.pan_rad == steps[0].ptz.pan_rad
                && s.ptz.tilt_rad == steps[0].ptz.tilt_rad)
        );
    }
    let mut input = f.input.clone();
    input.frames[1].lens = "lens1-x2".into();
    assert!(matches!(calibrate(&input), Err(CalError::BadInput { .. })));
    input = f.input.clone();
    input.frames[0].role = FrameRole::Sweep {
        sweep: String::new(),
    };
    assert!(matches!(calibrate(&input), Err(CalError::BadInput { .. })));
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
fn lm_stopping_is_invariant_to_parameter_units() {
    struct Rescaled([f64; 2]);
    impl Problem for Rescaled {
        fn residuals(&self, x: &[f64], _: Option<usize>, _: &[f64]) -> Vec<f64> {
            let a = x[0] / self.0[0];
            let b = x[1] / self.0[1];
            vec![a * a - 4.0, b.exp() - 3.0, 0.1]
        }
    }
    let mut iterations = Vec::new();
    for units in [[1.0, 1.0], [2.0_f64.powi(30), 2.0_f64.powi(-30)]] {
        let fit = lm::solve(
            &Rescaled(units),
            vec![units[0], units[1]],
            &[1e-6 * units[0], 1e-6 * units[1]],
        )
        .unwrap();
        assert!((fit.x[0] / units[0] - 2.0).abs() < 1e-9);
        assert!((fit.x[1] / units[1] - 3.0_f64.ln()).abs() < 1e-9);
        iterations.push(fit.iterations);
    }
    assert_eq!(iterations[0], iterations[1]);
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
